use super::*;

fn pair() -> Pair {
    let id = uuid::Uuid::new_v4().to_string();
    Pair {
        login: Entry::new("fake.login", &id).unwrap(),
        protected: Entry::new("fake.protected", &id).unwrap(),
    }
}

fn denied() -> keyring::Error {
    keyring::Error::PlatformFailure("CANARY".into())
}

fn absent(item: &Entry) -> bool {
    matches!(item.get_password(), Err(keyring::Error::NoEntry))
}

#[test]
fn fresh_profile_and_ordinary_use_never_request_a_login_password() {
    let pair = pair();
    pair.login.fail_next(denied());
    pair.access(false, |entry| {
        assert!(absent(entry));
        entry.set_password("new").unwrap();
        Ok(())
    })
    .unwrap();
    pair.delete(false).unwrap();
    assert!(absent(&pair.protected));
    assert!(matches!(
        pair.login.get_password(),
        Err(keyring::Error::PlatformFailure(_))
    ));
}

#[test]
fn startup_blocks_legacy_items_without_consuming_the_approval() {
    for _ in 0..11 {
        let pair = pair();
        pair.login.set_password("old").unwrap();
        pair.login.fail_next(denied());
        for _ in 0..3 {
            assert!(matches!(
                pair.access::<()>(true, |_| panic!("read or write before migration")),
                Err(VaultError::MoveRequired)
            ));
        }
        let error = pair.transfer("").unwrap_err();
        assert!(!matches!(error, VaultError::MoveRequired));
        assert!(!format!("{error:?}").contains("CANARY"));
        assert!(absent(&pair.protected));
        assert_eq!(pair.login.get_password().unwrap(), "old");
        pair.transfer("").unwrap();
        assert_eq!(pair.protected.get_password().unwrap(), "old");
        assert!(absent(&pair.login));
    }
}

#[test]
fn interrupted_inspection_write_verification_and_removal_preserve_source_and_resume() {
    for (login, count) in [(false, 0), (false, 1), (false, 2), (true, 1)] {
        let pair = pair();
        pair.login.set_password("original").unwrap();
        let item = if login { &pair.login } else { &pair.protected };
        item.fail_after(count, denied());
        assert!(pair.transfer("").is_err());
        assert_eq!(pair.login.get_password().unwrap(), "original");
        assert!(pair
            .access::<()>(true, |_| panic!("staged value became live"))
            .is_err());
        pair.transfer("").unwrap();
        assert!(absent(&pair.login));
        assert_eq!(pair.protected.get_password().unwrap(), "original");
    }
}

#[test]
fn rotated_grants_are_never_replaced_by_a_retry_or_downgrade() {
    let pair = pair();
    pair.login.set_password("first").unwrap();
    pair.transfer("").unwrap();
    pair.access(false, |entry| {
        entry.set_password("rotated").unwrap();
        Ok(())
    })
    .unwrap();
    assert!(pair.transfer("").is_err());
    pair.login.set_password("from older version").unwrap();
    assert!(pair.transfer("").is_err());
    assert_eq!(pair.protected.get_password().unwrap(), "rotated");
    assert_eq!(pair.login.get_password().unwrap(), "from older version");
    assert!(pair
        .access::<()>(true, |_| panic!("conflicting copies"))
        .is_err());
    pair.delete(true).unwrap();
    assert!(absent(&pair.login) && absent(&pair.protected));
    pair.delete(false).unwrap();
}

#[test]
fn interrupted_forget_never_promotes_a_staged_copy() {
    for login in [true, false] {
        let pair = pair();
        pair.login.set_password("original").unwrap();
        pair.protected.set_password("original").unwrap();
        let item = if login { &pair.login } else { &pair.protected };
        item.fail_next(denied());
        assert!(pair.delete(true).is_err());
        assert!(!absent(&pair.login));
        assert_eq!(absent(&pair.protected), login);
        pair.delete(true).unwrap();
        assert!(absent(&pair.login) && absent(&pair.protected));
    }
}

#[test]
fn interrupted_move_cannot_rebind_a_staged_grant_to_a_replacement_server() {
    let pair = pair();
    pair.login.set_password("original").unwrap();
    pair.login.fail_after(1, denied());
    assert!(pair.transfer("instance-a:").is_err());
    assert!(pair.transfer("instance-b:").is_err());
    assert_eq!(pair.login.get_password().unwrap(), "original");
    pair.transfer("instance-a:").unwrap();
    assert_eq!(pair.protected.get_password().unwrap(), "instance-a:original");
    assert!(absent(&pair.login));
}
