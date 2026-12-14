//! Sign a disposable bundle as in docs/mac-keychain-check.md. This example
//! deliberately cannot address a production namespace or accept secret input.
#[cfg(target_os = "macos")]
#[path = "../src/credentials/mac.rs"]
mod mac;

#[cfg(target_os = "macos")]
fn main() {
    let mut args = std::env::args().skip(1);
    let mode = args.next().unwrap();
    let run = args.next().unwrap().parse::<uuid::Uuid>().unwrap();
    assert_eq!(
        std::env::var("MAITERM_KEYCHAIN_PROBE_RUN").unwrap().parse(),
        Ok(run)
    );
    let service = format!(
        "org.maiterm.synthetic.protected.{}",
        run.to_string().to_uppercase()
    );
    for i in 0..11 {
        let item = mac::entry(&service, &format!("synthetic-{i}")).expect("provisioning");
        let value = format!("SYNTHETIC-ONLY-{i}-{}", "x".repeat(1024));
        let verify = |expected: &str| assert!(item.get_password().is_ok_and(|v| v == expected));
        let missing = || matches!(item.get_password(), Err(keyring::Error::NoEntry));
        match mode.as_str() {
            "seed" => {
                assert!(missing());
                assert!(item.set_password(&value).is_ok());
                verify(&value);
            }
            "rotate" => {
                verify(&value);
                assert!(item.set_password("synthetic-rotation").is_ok());
                verify("synthetic-rotation");
                assert!(item.set_password(&value).is_ok());
                verify(&value);
            }
            "verify" => verify(&value),
            "clean" => {
                if missing() {
                    continue;
                }
                assert!(item
                    .get_password()
                    .is_ok_and(|v| v == value || v == "synthetic-rotation"));
                assert!(item.delete_credential().is_ok());
                assert!(missing());
            }
            _ => panic!("expected seed, verify, rotate or clean"),
        }
    }
    println!("Rust {mode} passed for 11 synthetic items");
}

#[cfg(not(target_os = "macos"))]
fn main() {}
