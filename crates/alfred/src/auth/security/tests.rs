use super::*;
use crate::auth::audit::Query;
use crate::auth::{NewUser, Scope, TokenKind};
use crate::core::storage::Storage;

fn auth() -> (Auth, tempfile::TempDir, User, User) {
    let (s, d) = Storage::temp();
    let a = Auth::new(s);
    let owner = a.onboard("owner", "password123", "Owner", None, true).unwrap();
    let bob = a
        .create_user_as(
            &owner,
            &NewUser {
                username: "bob".into(),
                password: "password123".into(),
                name: "Bob".into(),
                role: Some(Role::Member),
                scope: Some(Scope { all: true, ..Default::default() }),
                ..Default::default()
            },
        )
        .unwrap();
    (a, d, owner, bob)
}

fn code_now(secret: &str) -> String {
    let step = totp::step_of(Utc::now().timestamp() as u64);
    format!("{:06}", totp::code_at(&totp::base32_decode(secret).unwrap(), step))
}

use crate::auth::totp;

#[test]
fn settings_validate_and_persist() {
    let (a, _d, ..) = auth();
    let s = a.security();
    assert!(s.step_up && s.step_up_minutes == 5 && s.audit_days == 90 && s.guest_cleanup_days == 7);
    assert_eq!(a.history_window(Role::Restricted), Some(Duration::hours(24)));
    assert_eq!(a.history_window(Role::Member), None);
    assert_eq!(a.history_window(Role::Admin), None);
    assert!(a.set_security(SecuritySettings { step_up_minutes: 0, ..s.clone() }).is_err());
    assert!(a.set_security(SecuritySettings { audit_days: 1000, ..s.clone() }).is_err());
    let mut h = s.history_hours.clone();
    h.restricted = 0;
    assert!(a.set_security(SecuritySettings { history_hours: h, ..s.clone() }).is_err(), "restricted always limited");
    let new = SecuritySettings { step_up_minutes: 10, audit_days: 30, history_hours: HistoryWindows { member: Some(168), restricted: 48, guest: 12 }, ..s };
    a.set_security(new.clone()).unwrap();
    assert_eq!(a.audit.retention_days(), 30);
    assert_eq!(a.history_window(Role::Member), Some(Duration::hours(168)));
    assert_eq!(a.history_window(Role::Guest), Some(Duration::hours(12)));
    // Survives a restart.
    let b = Auth::new(a.storage.clone());
    assert_eq!(b.security(), new);
}

#[test]
fn step_up_with_password_or_code_expires_and_is_per_session() {
    let (a, _d, _owner, bob) = auth();
    let tok = a.issue(&bob.id, "t", TokenKind::Session).unwrap();
    let other = a.issue(&bob.id, "t2", TokenKind::Session).unwrap();
    assert!(!a.step_up_fresh(&tok));
    assert!(a.step_up(&bob.id, &tok, Some("wrong-password"), None, "1.1.1.1").unwrap_err().downcast_ref::<StepUpFailed>().is_some());
    assert!(a.step_up(&bob.id, &tok, None, Some("123456"), "1.1.1.1").is_err(), "no authenticator: password only");
    let until = a.step_up(&bob.id, &tok, Some("password123"), None, "1.1.1.1").unwrap();
    assert!(until > Utc::now() + Duration::minutes(4));
    assert!(a.step_up_fresh(&tok));
    assert!(!a.step_up_fresh(&other), "bound to the session that verified");
    // The window ends.
    a.backdate_step_up(&tok, 6);
    assert!(!a.step_up_fresh(&tok));
    // Authenticator code path.
    let (secret, _) = a.mfa_setup(&bob.id).unwrap();
    a.mfa_enable(&bob.id, &code_now(&secret)).unwrap();
    // The enrolment used the current step: wait-free check with a replayed code fails…
    assert!(a.step_up(&bob.id, &tok, None, Some(&code_now(&secret)), "1.1.1.1").is_err(), "a code is accepted once");
    // …so pretend the last accepted step was earlier.
    let mut u = a.user(&bob.id).unwrap();
    u.totp.as_mut().unwrap().last_step -= 1;
    a.save_user(&u).unwrap();
    a.step_up(&bob.id, &tok, None, Some(&code_now(&secret)), "1.1.1.1").unwrap();
    assert!(a.step_up_fresh(&tok));
    assert!(a.step_up(&bob.id, &tok, None, Some("aaaa-bbbb"), "1.1.1.1").is_err(), "recovery codes are not a step-up");
}

#[test]
fn step_up_is_throttled() {
    let (a, _d, _owner, bob) = auth();
    let tok = a.issue(&bob.id, "t", TokenKind::Session).unwrap();
    for _ in 0..FREE_FAILURES_PAIR {
        let _ = a.step_up(&bob.id, &tok, Some("nope-nope"), None, "2.2.2.2");
    }
    assert!(a.step_up(&bob.id, &tok, Some("password123"), None, "2.2.2.2").unwrap_err().to_string().contains("too many"));
}

#[test]
fn temporary_grants_widen_until_they_end_and_are_removed_by_the_timer_sweep() {
    let (a, _d, owner, bob) = auth();
    // Restricted kid with one room.
    let kid = a
        .create_user_as(&owner, &NewUser { username: "kid".into(), password: "password123".into(), role: Some(Role::Restricted), ..Default::default() })
        .unwrap();
    let p = |u: &User| crate::auth::perm::Permissions::compile(u.role, &a.user(&u.id).unwrap().scope, None);
    assert!(!p(&kid).view("light.tv"));
    let new = |kind, value: &str, hours: f64| NewGrant { kind, value: value.into(), expires_at: None, hours: Some(hours), note: String::new() };
    // Validation.
    assert!(a.add_grant(&bob, &kid.id, &new(TempKind::Entity, "light.tv", 2.0)).is_err(), "members give nothing");
    assert!(a.add_grant(&owner, &owner.id, &new(TempKind::Entity, "light.tv", 2.0)).is_err(), "admins need nothing");
    assert!(a.add_grant(&owner, &kid.id, &new(TempKind::Entity, "light.tv", 24.0 * 40.0)).is_err(), "≤ 30 days");
    assert!(a.add_grant(&owner, &kid.id, &new(TempKind::Sensitive, "lock", 2.0)).is_err(), "restricted: exact entity only");
    assert!(a.add_grant(&owner, &kid.id, &new(TempKind::Sensitive, "cover.garage", 30.0)).is_err(), "restricted: ≤ 24 h");
    assert!(a.add_grant(&owner, &kid.id, &new(TempKind::Entity, "nonsense", 2.0)).is_err());
    let (_, g) = a.add_grant(&owner, &kid.id, &new(TempKind::Entity, "light.tv", 2.0)).unwrap();
    let (_, gs) = a.add_grant(&owner, &kid.id, &new(TempKind::Sensitive, "cover.garage", 2.0)).unwrap();
    let perms = p(&kid);
    assert!(perms.view("light.tv") && perms.control("light.tv", "turn_on", None));
    assert!(perms.control("cover.garage", "open_cover", None), "sensitive grant: see, control and open");
    assert!(!perms.view("light.other"));
    // Member: domain-wide sensitive grant ("can unlock until Sunday").
    let (_, _) = a.add_grant(&owner, &bob.id, &new(TempKind::Sensitive, "lock", 1.0)).unwrap();
    assert!(p(&bob).control("lock.front", "unlock", None));
    // A scope edit keeps them.
    a.update_user_as(
        &owner,
        &kid.id,
        &crate::auth::UserEdit { scope: Some(Scope { entities: vec!["light.desk".into()], ..Default::default() }), ..Default::default() },
    )
    .unwrap();
    assert_eq!(a.user(&kid.id).unwrap().scope.temporary.len(), 2);
    // Expired grants are ignored when compiling, even before the sweep.
    let mut u = a.user(&kid.id).unwrap();
    u.scope.temporary.iter_mut().find(|x| x.id == g.id).unwrap().expires_at = Utc::now() - Duration::seconds(1);
    a.save_user(&u).unwrap();
    assert!(!p(&kid).view("light.tv"), "expired grant ignored");
    assert!(p(&kid).view("cover.garage"), "the other grant still runs");
    // The sweep removes it and logs it; the next end is the remaining grant's.
    assert_eq!(a.next_grant_end().map(|t| t <= Utc::now()), Some(true));
    assert_eq!(a.expire_grants(Utc::now()), 1);
    assert_eq!(a.user(&kid.id).unwrap().scope.temporary.len(), 1);
    let (log, _) = a.audit.list(&Query { kind: Some(kind::GRANT_EXPIRED.into()), ..Default::default() });
    assert_eq!(log.len(), 1);
    assert_eq!(log[0].target_id.as_deref(), Some(kid.id.as_str()));
    assert!(log[0].action.as_deref().unwrap().contains("light.tv"));
    // Removing early.
    let (_, removed) = a.remove_grant(&owner, &kid.id, &gs.id).unwrap();
    assert_eq!(removed.value, "cover.garage");
    assert!(a.user(&kid.id).unwrap().scope.temporary.is_empty());
    assert!(a.remove_grant(&owner, &kid.id, &gs.id).is_err());
}

#[test]
fn cached_permissions_rebuild_when_a_grant_ends() {
    let (a, _d, owner, _bob) = auth();
    let (hub, _hd) = crate::testkit::hub();
    let kid = a
        .create_user_as(&owner, &NewUser { username: "kid".into(), password: "password123".into(), role: Some(Role::Restricted), ..Default::default() })
        .unwrap();
    a.add_grant(&owner, &kid.id, &NewGrant { kind: TempKind::Entity, value: "light.tv".into(), expires_at: None, hours: Some(1.0), note: String::new() })
        .unwrap();
    let u = a.user(&kid.id).unwrap();
    assert!(a.principal(&u, &hub).can_view("light.tv"));
    // Same user record (as a long-lived connection holds it), the grant ends.
    let mut ended = u.clone();
    ended.scope.temporary[0].expires_at = Utc::now() + Duration::milliseconds(30);
    assert!(a.principal(&ended, &hub).can_view("light.tv"));
    std::thread::sleep(std::time::Duration::from_millis(60));
    assert!(!a.principal(&ended, &hub).can_view("light.tv"), "cache rebuilt after the grant's end");
}

#[test]
fn expired_guests_are_removed_after_the_grace_period() {
    let (a, _d, owner, _bob) = auth();
    let link = crate::auth::NewGuestLink { name: "Sitter".into(), expires_at: Some(Utc::now() + Duration::hours(2)), ..Default::default() };
    let (_, l) = a.create_guest_link(&owner, &link).unwrap();
    let tok = a.issue(&l.user_id, "t", TokenKind::Session).unwrap();
    let mut g = a.user(&l.user_id).unwrap();
    // Ended 3 days ago: inside the 7-day grace period.
    g.expires_at = Some(Utc::now() - Duration::days(3));
    a.save_user(&g).unwrap();
    assert_eq!(a.cleanup_guests(Utc::now()), 0);
    assert!(a.user(&l.user_id).is_some());
    assert_eq!(a.cleanup_guests(Utc::now() + Duration::days(5)), 1);
    assert!(a.user(&l.user_id).is_none());
    assert!(a.token_info(&tok).is_none(), "sessions gone");
    assert!(a.guest_links().is_empty(), "links gone");
    let (log, _) = a.audit.list(&Query { kind: Some(kind::GUEST_CLEANUP.into()), ..Default::default() });
    assert_eq!(log.len(), 1);
    assert_eq!(log[0].source.as_deref(), Some("system"));
    // Members are never swept.
    assert!(a.users().iter().any(|u| u.username == "bob"));
}
