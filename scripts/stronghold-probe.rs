// Synthetic experiment only. This intentionally public key must never protect real data.
use std::{
    env,
    path::Path,
    sync::{
        atomic::{AtomicUsize, Ordering::SeqCst},
        Barrier, OnceLock,
    },
    thread,
    time::Instant,
};
use tauri_plugin_stronghold::stronghold::Stronghold;

const KEY: [u8; 32] = [0x41; 32];
const COUNT: usize = 11;

#[cfg(target_os = "macos")]
#[link(name = "Security", kind = "framework")]
extern "C" {
    fn SecKeychainSetUserInteractionAllowed(allow: u8) -> i32;
}

fn value(i: usize) -> Vec<u8> {
    format!(
        "SYNTHETIC-{}-{i}-{}",
        if i == 10 { "token" } else { "oauth" },
        "X".repeat(1024)
    )
    .into_bytes()
}

fn main() {
    let mode = env::args().nth(1).unwrap();
    let profile = env::args().nth(2).unwrap();
    assert!(profile.len() == 16 && profile.bytes().all(|b| b.is_ascii_hexdigit()));
    assert!(matches!(
        mode.as_str(),
        "seed" | "open" | "interactive" | "clean" | "bench"
    ));
    #[cfg(target_os = "macos")]
    if mode != "interactive" {
        // This process only. A required interaction returns an error instead of opening UI.
        assert_eq!(unsafe { SecKeychainSetUserInteractionAllowed(0) }, 0);
    }
    let service = format!("org.maiterm.sandbox.stronghold.{profile}");
    let entry = || keyring::Entry::new(&service, "synthetic-only");
    let name = format!("{profile}.snapshot");
    let path = Path::new(&name);
    if mode == "clean" {
        let item = entry().unwrap();
        assert!(item.get_secret().unwrap() == KEY);
        item.delete_credential().unwrap();
        assert!(matches!(item.get_secret(), Err(keyring::Error::NoEntry)));
        return;
    }
    if mode == "bench" {
        assert!(path.is_file());
        assert!(Stronghold::new(path, vec![0x42; 32]).is_err());
        let mut times = vec![];
        for _ in 0..51 {
            let start = Instant::now();
            let db = Stronghold::new(path, KEY.to_vec()).unwrap();
            let client = db.load_client(b"mcp").unwrap();
            for i in 0..COUNT {
                assert!(client.store().get(&[i as u8]).unwrap().unwrap() == value(i));
            }
            times.push(start.elapsed().as_micros());
        }
        times.sort_unstable();
        println!(
            "open and verify 11, no keyring, us p50={} p95={}",
            times[25], times[48]
        );
        return;
    }
    let seed = mode == "seed";
    if seed {
        assert!(!path.exists());
    } else {
        assert!(path.is_file());
    }
    let ready = Barrier::new(COUNT);
    let db = OnceLock::new();
    let reads = AtomicUsize::new(0);
    let start = Instant::now();
    let success = thread::scope(|s| {
        let jobs: Vec<_> = (0..COUNT)
            .map(|i| {
                s.spawn({
                    let (ready, db, reads, entry) = (&ready, &db, &reads, &entry);
                    move || {
                        ready.wait();
                        let shared = db.get_or_init(|| {
                            // A panic leaves OnceLock empty, letting each waiter retry the OS read.
                            let e = entry().map_err(|_| "entry unavailable")?;
                            reads.fetch_add(1, SeqCst);
                            let key = match e.get_secret() {
                                Err(keyring::Error::NoEntry) if seed => {
                                    e.set_secret(&KEY).map_err(|_| "create failed")?;
                                    KEY.to_vec()
                                }
                                Ok(k) if !seed && k == KEY => k,
                                Err(_) => return Err("read failed"),
                                _ => return Err("unexpected probe item"),
                            };
                            let held =
                                Stronghold::new(path, key).map_err(|_| "snapshot open failed")?;
                            let client = if seed {
                                held.create_client(b"mcp")
                            } else {
                                held.load_client(b"mcp")
                            }
                            .map_err(|_| "client initialization failed")?;
                            Ok((held, client))
                        });
                        let Ok((_, client)) = shared else {
                            return false;
                        };
                        if seed {
                            client
                                .store()
                                .insert(vec![i as u8], value(i), None)
                                .unwrap();
                        }
                        assert!(client.store().get(&[i as u8]).unwrap().unwrap() == value(i));
                        true
                    }
                })
            })
            .collect();
        jobs.into_iter()
            .map(|job| job.join().unwrap() as usize)
            .sum::<usize>()
    });
    let reads = reads.load(SeqCst);
    println!(
        "{mode} reads={reads} verified={success}/{COUNT} elapsed_us={}",
        start.elapsed().as_micros()
    );
    let (held, _) = db.into_inner().unwrap().unwrap_or_else(|err| {
        eprintln!("probe error: {err}");
        std::process::exit(2)
    });
    assert_eq!(reads, 1);
    assert_eq!(success, COUNT);
    if seed {
        let before = Instant::now();
        held.save().unwrap();
        println!(
            "save_us={} bytes={}",
            before.elapsed().as_micros(),
            path.metadata().unwrap().len()
        );
    }
}
