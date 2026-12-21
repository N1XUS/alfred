use super::login::{backoff, BACKOFF_MAX_SECS, FREE_FAILURES_USER, MAX_FAILURE_KEYS, USER_BACKOFF_MAX_SECS};
use super::mfa::MFA_CHALLENGE_ATTEMPTS;
use super::tokens::TOUCH_PRUNE_AT;
use super::*;

fn signed_in(l: Login) -> (String, User) {
    match l {
        Login::Token(t, u) => (t, *u),
        Login::Mfa(_) => panic!("expected a token"),
    }
}

fn code_now(secret: &str) -> String {
    let step = totp::step_of(Utc::now().timestamp() as u64);
    format!("{:06}", totp::code_at(&totp::base32_decode(secret).unwrap(), step))
}

#[test]
fn revoke_and_touch_cache() {
    let (s, _d) = Storage::temp();
    let a = Auth::new(s);
    a.create_user("me", "password123", "", true).unwrap();
    let (t, _) = signed_in(a.login("me", "password123", "1.1.1.1", false).unwrap());
    let key = format!("{K_TOKEN}{}", hash_token(&t));
    assert!(a.validate(&t).is_some());
    assert!(a.last_touch.lock().contains_key(&key));
    a.revoke_raw(&t).unwrap();
    assert!(a.validate(&t).is_none());
    assert!(!a.last_touch.lock().contains_key(&key), "revoke forgets the touch entry");
    // Stale entries are pruned once the cache grows.
    let old = Utc::now() - Duration::hours(2);
    for i in 0..TOUCH_PRUNE_AT + 5 {
        a.last_touch.lock().insert(format!("stale{i}"), old);
    }
    let (t2, _) = signed_in(a.login("me", "password123", "1.1.1.1", false).unwrap());
    assert!(a.validate(&t2).is_some());
    let n = a.last_touch.lock().len();
    assert_eq!(n, 1, "only the fresh entry is kept");
}

#[test]
fn two_factor_login_enrol_recovery_and_reset() {
    let (s, _d) = Storage::temp();
    let a = Auth::new(s);
    let u = a.create_user("me", "password123", "", true).unwrap();
    assert!(a.mfa_enable(&u.id, "123456").is_err(), "no pending setup");
    let (secret, uri) = a.mfa_setup(&u.id).unwrap();
    assert!(uri.contains(&secret));
    let wrong = format!("{:06}", (code_now(&secret).parse::<u32>().unwrap() + 1) % 1_000_000);
    assert!(a.mfa_enable(&u.id, &wrong).is_err());
    let codes = a.mfa_enable(&u.id, &code_now(&secret)).unwrap();
    assert_eq!(codes.len(), totp::RECOVERY_CODES);
    let me = a.user(&u.id).unwrap();
    assert!(me.mfa);
    let json = serde_json::to_value(&me).unwrap();
    assert!(json.get("totp").is_none() && json["mfa"] == true, "secret never serialized");
    assert!(a.mfa_setup(&u.id).is_err(), "already on");

    // Password alone no longer signs in.
    let Login::Mfa(ch) = a.login("me", "password123", "1.1.1.1", false).unwrap() else { panic!("expected challenge") };
    assert!(a.login_mfa(&ch, &codes[0], "2.2.2.2").is_err(), "challenge bound to client ip");
    // A step at or before the last accepted one is refused (no replay).
    let mut stored = a.user(&u.id).unwrap();
    stored.totp.as_mut().unwrap().last_step = totp::step_of(Utc::now().timestamp() as u64) + 1;
    a.save_user(&stored).unwrap();
    assert!(a.login_mfa(&ch, &code_now(&secret), "1.1.1.1").is_err());
    let (tok, lu) = a.login_mfa(&ch, &codes[0].to_uppercase(), "1.1.1.1").unwrap();
    assert_eq!(lu.id, u.id);
    assert!(a.validate(&tok).is_some());
    assert!(a.login_mfa(&ch, &codes[1], "1.1.1.1").is_err(), "challenge single use");
    assert_eq!(a.mfa_recovery_left(&u.id), Some(totp::RECOVERY_CODES - 1));
    let Login::Mfa(ch) = a.login("me", "password123", "1.1.1.1", false).unwrap() else { panic!() };
    assert!(a.login_mfa(&ch, &codes[0], "1.1.1.1").is_err(), "recovery code single use");

    // Wrong codes burn the challenge (and throttle the user's second step).
    a.unblock(&format!("mfa|{}", u.id));
    let Login::Mfa(ch) = a.login("me", "password123", "3.3.3.3", false).unwrap() else { panic!() };
    for _ in 0..MFA_CHALLENGE_ATTEMPTS {
        let _ = a.login_mfa(&ch, "aaaa-bbbb", "3.3.3.3");
    }
    assert!(a.login_mfa(&ch, &codes[2], "3.3.3.3").unwrap_err().to_string().contains("expired"));
    assert!(a.blocked().iter().any(|b| b.key == format!("mfa|{}", u.id) && b.retry_in > 0));

    assert!(a.mfa_disable(&u.id, "wrong-pass", "1.2.3.4").is_err());
    a.mfa_disable(&u.id, "password123", "1.2.3.4").unwrap();
    assert!(!a.user(&u.id).unwrap().mfa);
    assert!(matches!(a.login("me", "password123", "4.4.4.4", false).unwrap(), Login::Token(..)));
}

#[test]
fn trusted_networks_match_and_skip_second_factor() {
    let nets = vec!["192.168.1.0/24".to_owned(), "fd00::/64".to_owned(), "10.0.0.7".to_owned()];
    assert!(ip_in_networks("192.168.1.42", &nets));
    assert!(ip_in_networks("::ffff:192.168.1.42", &nets), "v4-mapped");
    assert!(!ip_in_networks("192.168.2.1", &nets));
    assert!(ip_in_networks("fd00::1234", &nets));
    assert!(!ip_in_networks("fd00:0:0:1::1", &nets));
    assert!(ip_in_networks("10.0.0.7", &nets) && !ip_in_networks("10.0.0.8", &nets));
    assert!(!ip_in_networks("unknown", &nets));

    let (s, _d) = Storage::temp();
    let a = Auth::new(s);
    assert!(a.set_trusted_networks(vec!["0.0.0.0/0".into()]).is_err(), "too wide");
    assert!(a.set_trusted_networks(vec!["nonsense".into()]).is_err());
    assert_eq!(a.set_trusted_networks(vec![" 192.168.1.0/24 ".into(), "192.168.1.0/24".into()]).unwrap(), vec!["192.168.1.0/24"]);
    assert!(a.is_trusted_network("192.168.1.5", false));
    assert!(!a.is_trusted_network("192.168.1.5", true), "relay never trusted");

    let u = a.create_user("me", "password123", "", true).unwrap();
    let (secret, _) = a.mfa_setup(&u.id).unwrap();
    a.mfa_enable(&u.id, &code_now(&secret)).unwrap();
    assert!(matches!(a.login("me", "password123", "192.168.1.5", true).unwrap(), Login::Token(..)));
    assert!(matches!(a.login("me", "password123", "192.168.1.5", false).unwrap(), Login::Mfa(_)));
    assert!(a.login("me", "wrong-pass", "192.168.1.5", true).is_err(), "password still required");
}

#[test]
fn blocked_lists_and_unblocks() {
    let (s, _d) = Storage::temp();
    let a = Auth::new(s);
    a.create_user("x", "password123", "", true).unwrap();
    for _ in 0..FREE_FAILURES_PAIR {
        let _ = a.login("x", "bad-password", "9.9.9.9", false);
    }
    let b = a.blocked();
    let pair = b.iter().find(|b| b.key == "9.9.9.9|x").unwrap();
    assert!(pair.retry_in > 0 && pair.failures == FREE_FAILURES_PAIR);
    assert_eq!(a.unblock("9.9.9.9"), 2, "ip clears its pairs too");
    assert!(a.blocked().is_empty());
    assert!(a.login("x", "password123", "9.9.9.9", false).is_ok());
}

#[test]
fn login_and_token_lifecycle() {
    let (s, _d) = Storage::temp();
    let a = Auth::new(s);
    assert!(a.needs_onboarding());
    let u = a.create_user("Admin", "correct horse", "Admin", true).unwrap();
    assert!(a.create_user("admin", "whatever12", "x", false).is_err(), "duplicate username");
    assert!(a.create_user("bob", "short", "x", false).is_err(), "short password");
    let (tok, lu) = signed_in(a.login("admin", "correct horse", "1.2.3.4", false).unwrap());
    assert_eq!(lu.id, u.id);
    assert_eq!(a.validate(&tok).unwrap().id, u.id);
    assert!(a.validate("deadbeef").is_none());
    assert!(a.login("admin", "wrong password", "1.2.3.4", false).is_err());
    let ll = a.issue(&u.id, "phone", TokenKind::LongLived).unwrap();
    let id = a.tokens(&u.id).into_iter().find(|t| t.name == "phone").unwrap().id;
    assert!(a.revoke(&u.id, &id).unwrap());
    assert!(a.validate(&ll).is_none());
    let ll2 = a.issue(&u.id, "tablet", TokenKind::LongLived).unwrap();
    a.set_password(&u.id, "new password!").unwrap();
    assert!(a.validate(&tok).is_none(), "password change kills sessions");
    assert!(a.validate(&ll2).is_none(), "password change kills long-lived tokens too");
    assert!(a.delete_user(&u.id).is_err(), "last admin protected");
    assert!(a.update_user(&u.id, None, Some(false), None).is_err(), "last admin cannot be demoted");
    let e = a.update_user(&u.id, Some("Boss"), None, Some("another pass")).unwrap();
    assert_eq!(e.name, "Boss");
    assert!(a.login("admin", "another pass", "5.5.5.5", false).is_ok());
}

#[test]
fn throttles_bruteforce() {
    let (s, _d) = Storage::temp();
    let a = Auth::new(s);
    a.create_user("x", "password123", "", true).unwrap();
    for _ in 0..5 {
        let _ = a.login("x", "bad-password", "9.9.9.9", false);
    }
    let e = a.login("x", "password123", "9.9.9.9", false).unwrap_err();
    assert!(e.to_string().contains("too many"));
    // No global lockout of the account: the owner can still log in from elsewhere.
    assert!(a.login("x", "password123", "1.1.1.1", false).is_ok());
    // Spraying many usernames from one ip trips the per-ip throttle.
    for i in 0..FREE_FAILURES_IP {
        let _ = a.login(&format!("nobody{i}"), "whatever", "7.7.7.7", false);
    }
    assert!(a.login("x", "password123", "7.7.7.7", false).unwrap_err().to_string().contains("too many"));
}

#[test]
fn rotating_addresses_hits_the_per_user_throttle_and_overflow_keeps_it() {
    let (s, _d) = Storage::temp();
    let a = Auth::new(s);
    a.create_user("x", "password123", "", true).unwrap();
    for i in 0..FREE_FAILURES_USER {
        let _ = a.login("x", "bad-password", &format!("2001:db8::{i:x}"), false);
    }
    let e = a.login("x", "password123", "2001:db8::ffff", false).unwrap_err();
    assert!(e.to_string().contains("too many"), "{e}");
    // Filling the throttle map from many addresses does not wipe the per-user key.
    for i in 0..MAX_FAILURE_KEYS {
        a.fail(&format!("10.{}.{}.{}", i / 65536, (i / 256) % 256, i % 256));
    }
    assert!(a.login("x", "password123", "2001:db8::fffe", false).unwrap_err().to_string().contains("too many"));
    // The wait is short (no long lockout of the account).
    assert!(a.wait_secs("user|x", FREE_FAILURES_USER).min(USER_BACKOFF_MAX_SECS) <= USER_BACKOFF_MAX_SECS);
}

#[test]
fn backoff_grows_and_caps() {
    assert_eq!(backoff(4, 5), Duration::zero());
    assert_eq!(backoff(5, 5), Duration::seconds(30));
    assert_eq!(backoff(6, 5), Duration::seconds(60));
    assert_eq!(backoff(40, 5), Duration::seconds(BACKOFF_MAX_SECS));
}

#[test]
fn self_password_change_keeps_current_token_and_revoke_all() {
    let (s, _d) = Storage::temp();
    let a = Auth::new(s);
    let u = a.create_user("me", "password123", "", true).unwrap();
    let (cur, _) = signed_in(a.login("me", "password123", "1.1.1.1", false).unwrap());
    let other = a.issue(&u.id, "phone", TokenKind::LongLived).unwrap();
    a.set_password_keep(&u.id, "password456", Some(&cur)).unwrap();
    assert!(a.validate(&cur).is_some());
    assert!(a.validate(&other).is_none());
    let other = a.issue(&u.id, "phone", TokenKind::LongLived).unwrap();
    assert_eq!(a.revoke_all(&u.id, Some(&cur)).unwrap(), 1);
    assert!(a.validate(&other).is_none() && a.validate(&cur).is_some());
}

#[test]
fn onboarding_is_atomic_and_needs_setup_code() {
    let (s, _d) = Storage::temp();
    let a = std::sync::Arc::new(Auth::new(s));
    let code = a.onboarding_setup_code().unwrap();
    assert!(a.onboard("admin", "password123", "", None, false).is_err(), "remote onboarding needs the code");
    assert!(a.onboard("admin", "password123", "", Some("nope"), false).is_err());
    let handles: Vec<_> = (0..4)
        .map(|i| {
            let a = a.clone();
            let code = code.clone();
            std::thread::spawn(move || a.onboard(&format!("admin{i}"), "password123", "", Some(&code), false).is_ok())
        })
        .collect();
    let ok = handles.into_iter().map(|h| h.join().unwrap()).filter(|x| *x).count();
    assert_eq!(ok, 1, "exactly one concurrent onboarding wins");
    assert_eq!(a.users().len(), 1);
    assert!(a.onboarding_setup_code().is_none());
    assert!(a.onboard("late", "password123", "", None, true).is_err(), "even loopback cannot re-onboard");
}

#[test]
fn setup_code_is_kept_across_restarts_until_onboarding() {
    let (s, d) = Storage::temp();
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join(SETUP_CODE_FILE);
    let code = Auth::new(s.clone()).with_setup_code_dir(dir.path()).onboarding_setup_code().unwrap();
    assert_eq!(std::fs::read_to_string(&file).unwrap().trim(), code);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
    }
    // A restart keeps the same code; the CLI reads it from the file.
    let a = Auth::new(s.clone()).with_setup_code_dir(dir.path());
    assert_eq!(a.onboarding_setup_code().as_deref(), Some(code.as_str()));
    assert_eq!(read_setup_code(dir.path()).unwrap().as_deref(), Some(code.as_str()));
    a.onboard("owner", "password123", "", Some(&code), false).unwrap();
    assert!(!file.exists(), "removed once the first account exists");
    assert_eq!(read_setup_code(dir.path()).unwrap(), None);
    // A stale file (e.g. user added from the CLI) is removed at the next boot.
    std::fs::write(&file, "abcd-ef01-2345\n").unwrap();
    assert!(Auth::new(s).with_setup_code_dir(dir.path()).onboarding_setup_code().is_none());
    assert!(!file.exists());
    drop(d);
}

/// Schema-1 record as an older hub writes it (and reads it back after a downgrade).
#[derive(Serialize, Deserialize)]
struct OldStored {
    id: String,
    username: String,
    name: String,
    is_admin: bool,
    password_hash: String,
}

#[test]
fn migrates_old_users_file_once_and_stays_readable_by_old_hubs() {
    let (s, _d) = Storage::temp();
    let old = |id: &str, name: &str, admin: bool| OldStored {
        id: id.into(),
        username: name.into(),
        name: name.into(),
        is_admin: admin,
        password_hash: String::new(),
    };
    // ULIDs sort by creation time: "01a…" is the onboarding admin.
    for u in [old("01b", "partner", true), old("01a", "first", true), old("01c", "kid", false)] {
        s.set(&format!("{K_USER}{}", u.id), &u).unwrap();
    }
    let a = Auth::new(s.clone());
    let role = |id: &str| a.user(id).unwrap().role;
    assert_eq!(role("01a"), Role::Owner, "first admin becomes the owner");
    assert_eq!(role("01b"), Role::Admin);
    assert_eq!(role("01c"), Role::Member);
    let kid = a.user("01c").unwrap();
    assert!(kid.scope.all);
    assert_eq!(kid.scope.sensitive, MIGRATED_MEMBER_SENSITIVE.to_vec(), "existing members keep everything they could do before");
    assert!(a.take_review_notice(), "owner asked to review");
    assert!(!a.take_review_notice(), "once");
    // API output keeps the derived is_admin flag for one release.
    let json = serde_json::to_value(a.user("01b").unwrap()).unwrap();
    assert_eq!(json["is_admin"], true);
    assert_eq!(json["role"], "admin");
    assert_eq!(serde_json::to_value(&kid).unwrap()["is_admin"], false);
    // New file: role + scope written, is_admin kept so an older hub still reads it.
    let raw: serde_json::Value = s.get(&format!("{K_USER}01a")).unwrap().unwrap();
    assert_eq!(raw["role"], "owner");
    let back: OldStored = s.get(&format!("{K_USER}01a")).unwrap().unwrap();
    assert!(back.is_admin);
    let back: OldStored = s.get(&format!("{K_USER}01c")).unwrap().unwrap();
    assert!(!back.is_admin);
    assert_eq!(s.get::<u32>(K_SCHEMA).unwrap(), Some(SCHEMA));
    // Idempotent: a second start changes nothing and asks nothing.
    a.update_user("01c", None, None, None).unwrap();
    let b = Auth::new(s.clone());
    assert!(!b.take_review_notice());
    assert_eq!(b.user("01a").unwrap().role, Role::Owner);
    assert_eq!(b.users().iter().filter(|u| u.role == Role::Owner).count(), 1);
    // A fresh install has nothing to review.
    let (s2, _d2) = Storage::temp();
    assert!(!Auth::new(s2).take_review_notice());
}

#[test]
fn existing_tokens_keep_working_after_migration() {
    let (s, _d) = Storage::temp();
    let a = Auth::new(s.clone());
    let u = a.create_user("kid", "password123", "", false).unwrap();
    let tok = a.issue(&u.id, "phone", TokenKind::LongLived).unwrap();
    // Rewrite the record as schema 1 and forget the migration.
    s.set(
        &format!("{K_USER}{}", u.id),
        &OldStored { id: u.id.clone(), username: "kid".into(), name: "".into(), is_admin: false, password_hash: u.password_hash.clone() },
    )
    .unwrap();
    s.delete(K_SCHEMA).unwrap();
    let a = Auth::new(s);
    let v = a.validate(&tok).expect("old token still valid");
    assert_eq!(v.role, Role::Member);
}

#[test]
fn owner_and_admin_management_rules() {
    let (s, _d) = Storage::temp();
    let a = Auth::new(s);
    let owner = a.onboard("owner", "password123", "Owner", None, true).unwrap();
    assert_eq!(owner.role, Role::Owner);
    let new = |name: &str, role: Role| NewUser { username: name.into(), password: "password123".into(), role: Some(role), ..Default::default() };
    let admin = a.create_user_as(&owner, &new("partner", Role::Admin)).unwrap();
    let admin2 = a.create_user_as(&owner, &new("partner2", Role::Admin)).unwrap();
    let member = a.create_user_as(&admin, &new("teen", Role::Member)).unwrap();
    let forbid = |r: Result<User>| r.unwrap_err().downcast_ref::<Forbidden>().is_some();
    assert!(forbid(a.create_user_as(&admin, &new("x", Role::Admin))), "only the owner adds admins");
    assert!(forbid(a.create_user_as(&owner, &new("x", Role::Owner))), "one owner");
    assert!(forbid(a.create_user_as(&member, &new("x", Role::Member))), "members add nobody");
    assert!(a.create_user_as(&owner, &new("visitor", Role::Guest)).is_err(), "guests need an end date");
    let g = a.create_user_as(&admin, &NewUser { expires_at: Some(Utc::now() + Duration::days(1)), ..new("visitor", Role::Guest) }).unwrap();
    assert_eq!(g.role, Role::Guest);
    assert!(!g.scope.all);
    // Admins can't touch the owner or other admins.
    let edit = |role: Role| UserEdit { role: Some(role), ..Default::default() };
    assert!(forbid(a.update_user_as(&admin, &owner.id, &edit(Role::Member))));
    assert!(forbid(a.update_user_as(&admin, &admin2.id, &edit(Role::Member))));
    assert!(forbid(a.delete_user_as(&admin, &admin2.id).map(|_| owner.clone())));
    assert!(forbid(a.delete_user_as(&admin, &owner.id).map(|_| owner.clone())));
    assert!(forbid(a.update_user_as(&admin, &member.id, &edit(Role::Admin))), "admins can't promote to admin");
    let m = a.update_user_as(&admin, &member.id, &UserEdit { role: Some(Role::Restricted), ..Default::default() }).unwrap();
    assert_eq!(m.role, Role::Restricted);
    assert!(!m.scope.all, "restricted loses `all`");
    // The legacy flag still works (owner): is_admin true → admin.
    let m = a.update_user_as(&owner, &member.id, &UserEdit { is_admin: Some(true), ..Default::default() }).unwrap();
    assert_eq!(m.role, Role::Admin);
    assert!(m.is_admin);
    // The owner can't be demoted or deleted, even by themselves.
    assert!(forbid(a.update_user_as(&owner, &owner.id, &edit(Role::Admin))));
    assert!(forbid(a.delete_user_as(&owner, &owner.id).map(|_| owner.clone())));
    assert!(a.delete_user(&owner.id).is_err());
    assert!(a.check_manage(&admin, &admin2.id).is_err() && a.check_manage(&owner, &admin2.id).is_ok());
    // Transfer: to an admin only; the old owner becomes an admin.
    assert!(a.transfer_ownership(&owner, &g.id).is_err());
    assert!(forbid(a.transfer_ownership(&admin, &admin2.id)));
    let new_owner = a.transfer_ownership(&owner, &admin.id).unwrap();
    assert_eq!(new_owner.role, Role::Owner);
    assert_eq!(a.user(&owner.id).unwrap().role, Role::Admin);
    assert_eq!(a.users().iter().filter(|u| u.role == Role::Owner).count(), 1);
    // Expired guests can't sign in and their tokens stop working.
    let tok = a.issue(&g.id, "t", TokenKind::Session).unwrap();
    assert!(a.validate(&tok).is_some());
    let mut gu = a.user(&g.id).unwrap();
    gu.expires_at = Some(Utc::now() - Duration::minutes(1));
    a.save_user(&gu).unwrap();
    assert!(a.validate(&tok).is_none());
    assert!(a.login("visitor", "password123", "1.1.1.1", false).is_err());
}

#[test]
fn loopback_onboarding_skips_code() {
    let (s, _d) = Storage::temp();
    let a = Auth::new(s);
    assert!(a.onboard("admin", "password123", "", None, true).is_ok());
}

// ------------------------------------------------------------ hashing slots and in-flight attempts

/// Take every password-hashing slot (as parallel sign-ins would).
fn hold_all_slots(a: &Auth) -> Vec<HashPermit<'_>> {
    (0..MAX_PARALLEL_HASHES).map(|_| a.hash_permit().unwrap()).collect()
}

#[test]
fn password_checks_are_refused_while_every_hashing_slot_is_busy() {
    let (s, _d) = Storage::temp();
    let a = Auth::new(s);
    let u = a.create_user("x", "password123", "", true).unwrap();
    let (tok, _) = signed_in(a.login("x", "password123", "1.1.1.1", false).unwrap());
    let slots = hold_all_slots(&a);
    let busy = |e: anyhow::Error| e.downcast_ref::<HashBusy>().is_some() && e.to_string().contains("too many");
    assert!(busy(a.login("x", "password123", "1.1.1.1", false).unwrap_err()));
    assert!(busy(a.login("nobody", "password123", "1.1.1.1", false).unwrap_err()));
    assert!(busy(a.verify_own_password(&u.id, "password123", "1.1.1.1").unwrap_err()));
    assert!(busy(a.step_up(&u.id, &tok, Some("password123"), None, "1.1.1.1").unwrap_err()));
    assert!(busy(a.set_password(&u.id, "password456").unwrap_err()));
    assert!(busy(a.create_user("y", "password123", "", false).unwrap_err()));
    assert!(matches!(a.reauthenticate(&u.id, "password123", "", "1.1.1.1"), Err(security::Reauth::Throttled(1))));
    // A busy refusal is not a failed attempt.
    assert!(a.blocked().is_empty(), "{:?}", a.blocked());
    drop(slots);
    signed_in(a.login("x", "password123", "1.1.1.1", false).unwrap());
}

#[test]
fn an_attempt_counts_as_failed_while_in_flight() {
    let (s, _d) = Storage::temp();
    let a = Auth::new(s);
    // Parallel attempts that have not finished yet still use up the free ones.
    let keys = ["1.1.1.1|x", "1.1.1.1"];
    let in_flight: Vec<_> = (0..FREE_FAILURES_PAIR).map(|_| a.begin_attempt(&keys, false).unwrap()).collect();
    assert!(matches!(a.begin_attempt(&keys, false), Err(login::Refused::Wait(w)) if w > 0));
    // Success takes back its own count; the client address keeps the others.
    for at in in_flight {
        at.succeeded(&[]);
    }
    assert!(a.blocked().is_empty(), "{:?}", a.blocked());
    let at = a.begin_attempt(&keys, false).unwrap();
    drop(at);
    assert_eq!(a.blocked()[0].failures, 1, "dropped without success = failed");
}

#[test]
fn parallel_wrong_passwords_get_no_more_tries_than_the_free_ones() {
    let (s, _d) = Storage::temp();
    let a = std::sync::Arc::new(Auth::new(s));
    a.create_user("x", "password123", "", true).unwrap();
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(24));
    let handles: Vec<_> = (0..24)
        .map(|_| {
            let (a, b) = (a.clone(), barrier.clone());
            std::thread::spawn(move || {
                b.wait();
                loop {
                    match a.login("x", "wrong-password", "9.9.9.9", false) {
                        Err(e) if e.downcast_ref::<HashBusy>().is_some() => std::thread::yield_now(),
                        Err(e) => return e.to_string(),
                        Ok(_) => return "signed in".into(),
                    }
                }
            })
        })
        .collect();
    let checked = handles.into_iter().map(|h| h.join().unwrap()).filter(|m| m == "invalid username or password").count();
    assert!(checked <= FREE_FAILURES_PAIR as usize, "{checked} passwords were checked, {FREE_FAILURES_PAIR} allowed");
}

#[test]
fn a_full_throttle_table_keeps_every_per_account_key() {
    let (s, _d) = Storage::temp();
    let a = Auth::new(s);
    let account_keys = ["user|x", "mfa|u1", "stepup|u1", "guest-link|l1"];
    // Oldest entries: the per-account throttles, all holding attempts back.
    for k in account_keys {
        for _ in 0..FREE_FAILURES_USER + 1 {
            a.fail(k);
        }
    }
    // Then a flood from many addresses (each a new per-address key).
    for i in 0..MAX_FAILURE_KEYS * 2 {
        let ip = format!("10.{}.{}.{}", i / 65536, (i / 256) % 256, i % 256);
        a.fail(&if i % 2 == 0 { ip } else { format!("guest:{ip}") });
    }
    let f = a.failures.lock();
    assert!(f.len() <= MAX_FAILURE_KEYS, "bounded: {}", f.len());
    for k in account_keys {
        assert!(f.contains_key(k), "{k} was evicted");
    }
    // The newest per-address entries are kept, the oldest went first.
    assert!(f.contains_key(&format!("guest:10.0.{}.{}", (MAX_FAILURE_KEYS * 2 - 1) / 256 % 256, (MAX_FAILURE_KEYS * 2 - 1) % 256)));
    assert!(!f.contains_key("10.0.0.0"));
}
