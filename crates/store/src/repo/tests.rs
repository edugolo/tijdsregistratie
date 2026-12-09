//! Repository tests against a throwaway database (`sqlx::test`).

use crypto::{BlindIndexKey, DataKeys, generate_key_line};
use sqlx::PgPool;
use uuid::Uuid;

use super::role::{self, Role};
use super::role::{ScopeKind, StaffScope, scope_allows_sites, scope_from_roles};
use super::site::{self, SiteInput, ZonePolicy};
use super::site_group::{self, DeleteOutcome};
use super::{audit, person, settings};
use chrono::NaiveTime;
use domain::{FollowUpPeriod, SignalOverrides, SignalSettings};

fn keys() -> (DataKeys, BlindIndexKey) {
    (
        DataKeys::parse(&generate_key_line(1)).unwrap(),
        BlindIndexKey::parse(&generate_key_line(1)).unwrap(),
    )
}

fn site_input(name: &str) -> SiteInput {
    SiteInput {
        name: name.to_string(),
        address: Some("Voorbeeldstraat 1, Voorbeeldstad".to_string()),
        lat: Some(51.0),
        lng: Some(4.0),
        radius_m: 120.0,
        break_minutes: 30,
        break_after_minutes: 360,
        zone_policy: ZonePolicy::Flag,
        active: true,
    }
}

#[sqlx::test(migrations = "../../migrations")]
async fn person_round_trip_decrypts(pool: PgPool) {
    let (k, b) = keys();
    let p = person::create_person(&pool, &k, &b, "Jan Peeters", None)
        .await
        .unwrap();
    assert_eq!(p.display_name, "Jan Peeters");
    assert!(p.active);
    assert_eq!(p.user_handle.len(), 16);
    assert_ne!(p.user_handle, p.id.as_bytes().to_vec());
    let got = person::get_person(&pool, &k, p.id).await.unwrap().unwrap();
    assert_eq!(got.display_name, "Jan Peeters");
    let by_handle = person::get_person_by_user_handle(&pool, &k, &p.user_handle)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(by_handle.id, p.id);
    assert!(
        person::get_person(&pool, &k, Uuid::new_v4())
            .await
            .unwrap()
            .is_none()
    );
}

#[sqlx::test(migrations = "../../migrations")]
async fn raw_row_contains_no_plaintext_name(pool: PgPool) {
    let (k, b) = keys();
    let name = "Jan Peeters";
    let p = person::create_person(&pool, &k, &b, name, None)
        .await
        .unwrap();
    let row: (Vec<u8>, Vec<u8>, Option<Vec<u8>>) = sqlx::query_as(
        "SELECT display_name_enc, webauthn_user_handle, name_index FROM person WHERE id = $1",
    )
    .bind(p.id)
    .fetch_one(&pool)
    .await
    .unwrap();
    let whole: String = sqlx::query_scalar("SELECT p::text FROM person p WHERE id = $1")
        .bind(p.id)
        .fetch_one(&pool)
        .await
        .unwrap();
    let needle = name.as_bytes();
    for blob in [&row.0, &row.1, row.2.as_ref().unwrap()] {
        assert!(!blob.windows(needle.len()).any(|w| w == needle));
    }
    assert!(!whole.to_lowercase().contains("peeters"));
    assert!(!whole.to_lowercase().contains("jan"));
}

#[sqlx::test(migrations = "../../migrations")]
async fn display_names_cover_the_given_ids_only(pool: PgPool) {
    let (k, b) = keys();
    let a = person::create_person(&pool, &k, &b, "Jan Peeters", None)
        .await
        .unwrap();
    let c = person::create_person(&pool, &k, &b, "Mia Maes", None)
        .await
        .unwrap();
    assert!(
        person::display_names(&pool, &k, &[])
            .await
            .unwrap()
            .is_empty()
    );
    let names = person::display_names(&pool, &k, &[a.id, c.id, Uuid::new_v4()])
        .await
        .unwrap();
    assert_eq!(names.len(), 2);
    assert_eq!(
        (names[&a.id].as_str(), names[&c.id].as_str()),
        ("Jan Peeters", "Mia Maes")
    );
}

#[sqlx::test(migrations = "../../migrations")]
async fn name_index_is_normalised(pool: PgPool) {
    let (k, b) = keys();
    let a = person::create_person(&pool, &k, &b, "  Jan  Peeters", None)
        .await
        .unwrap();
    let c = person::create_person(&pool, &k, &b, "jan peeters", None)
        .await
        .unwrap();
    let idx = |id: Uuid| {
        let pool = pool.clone();
        async move {
            sqlx::query_scalar::<_, Vec<u8>>("SELECT name_index FROM person WHERE id = $1")
                .bind(id)
                .fetch_one(&pool)
                .await
                .unwrap()
        }
    };
    assert_eq!(idx(a.id).await, idx(c.id).await);
}

#[sqlx::test(migrations = "../../migrations")]
async fn wrong_row_aad_fails_to_decrypt(pool: PgPool) {
    let (k, b) = keys();
    let p1 = person::create_person(&pool, &k, &b, "Eerste", None)
        .await
        .unwrap();
    let p2 = person::create_person(&pool, &k, &b, "Tweede", None)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE person SET display_name_enc = (SELECT display_name_enc FROM person WHERE id = $1) WHERE id = $2",
    )
    .bind(p1.id)
    .bind(p2.id)
    .execute(&pool)
    .await
    .unwrap();
    assert!(person::get_person(&pool, &k, p2.id).await.is_err());
}

#[sqlx::test(migrations = "../../migrations")]
async fn set_active_and_lists_sorted(pool: PgPool) {
    let (k, b) = keys();
    let s = site::create_site(&pool, &k, &site_input("School A"))
        .await
        .unwrap();
    let zed = person::create_person(&pool, &k, &b, "Zed", None)
        .await
        .unwrap();
    let amy = person::create_person(&pool, &k, &b, "amy", None)
        .await
        .unwrap();
    let other = person::create_person(&pool, &k, &b, "Other", None)
        .await
        .unwrap();
    role::assign(&pool, zed.id, Role::Employee, Some(s.id), None)
        .await
        .unwrap();
    role::assign(&pool, amy.id, Role::Employee, Some(s.id), None)
        .await
        .unwrap();

    let at_site = person::list_people_for_sites(&pool, &k, &[s.id])
        .await
        .unwrap();
    let names: Vec<_> = at_site.iter().map(|p| p.display_name.as_str()).collect();
    assert_eq!(names, ["amy", "Zed"]);
    assert!(
        person::list_people_for_sites(&pool, &k, &[])
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(person::list_all_people(&pool, &k).await.unwrap().len(), 3);

    assert!(person::set_active(&pool, other.id, false).await.unwrap());
    assert!(
        !person::get_person(&pool, &k, other.id)
            .await
            .unwrap()
            .unwrap()
            .active
    );
    assert!(
        !person::set_active(&pool, Uuid::new_v4(), false)
            .await
            .unwrap()
    );
    assert!(!person::is_active(&pool, other.id).await.unwrap());
}

#[sqlx::test(migrations = "../../migrations")]
async fn site_crud_and_zone(pool: PgPool) {
    let (k, _) = keys();
    let s = site::create_site(&pool, &k, &site_input("School A"))
        .await
        .unwrap();
    assert_eq!(
        s.address.as_deref(),
        Some("Voorbeeldstraat 1, Voorbeeldstad")
    );
    let raw: Option<Vec<u8>> = sqlx::query_scalar("SELECT address_enc FROM site WHERE id = $1")
        .bind(s.id)
        .fetch_one(&pool)
        .await
        .unwrap();
    let needle = b"Voorbeeldstraat";
    assert!(!raw.unwrap().windows(needle.len()).any(|w| w == needle));

    let zone = site::to_zone(&s).unwrap();
    assert_eq!(zone.id, s.id);
    assert_eq!(zone.radius_m, 120.0);

    let mut input = site_input("School A2");
    input.address = None;
    input.active = false;
    input.zone_policy = ZonePolicy::Block;
    let u = site::update_site(&pool, &k, s.id, &input).await.unwrap();
    assert_eq!(u.name, "School A2");
    assert!(u.address.is_none() && !u.active && u.zone_policy == ZonePolicy::Block);
    assert!(
        site::update_site(&pool, &k, Uuid::new_v4(), &input)
            .await
            .is_err()
    );

    let _b = site::create_site(&pool, &k, &site_input("School B"))
        .await
        .unwrap();
    assert_eq!(site::list_sites(&pool, &k, false).await.unwrap().len(), 2);
    let active = site::list_sites(&pool, &k, true).await.unwrap();
    assert_eq!(active.len(), 1);
    assert_eq!(active[0].name, "School B");
    assert!(
        site::get_site(&pool, &k, Uuid::new_v4())
            .await
            .unwrap()
            .is_none()
    );

    let mut no_geo = site_input("No geo");
    no_geo.lat = None;
    no_geo.lng = None;
    let n = site::create_site(&pool, &k, &no_geo).await.unwrap();
    assert!(site::to_zone(&n).is_none());
}

#[sqlx::test(migrations = "../../migrations")]
async fn only_employee_and_manager_are_swapped_at_a_site(pool: PgPool) {
    let (k, b) = keys();
    let s = site::create_site(&pool, &k, &site_input("A"))
        .await
        .unwrap();
    let p = person::create_person(&pool, &k, &b, "Eva Employee", None)
        .await
        .unwrap();
    role::assign(&pool, p.id, Role::Employee, Some(s.id), None)
        .await
        .unwrap();
    let mut conn = pool.acquire().await.unwrap();
    for (from, to) in [
        (Role::Employee, Role::Hr),
        (Role::Employee, Role::Admin),
        (Role::Hr, Role::Manager),
        (Role::Admin, Role::Employee),
        (Role::Manager, Role::Manager),
    ] {
        assert!(
            matches!(
                role::swap_role_at_site(&mut conn, p.id, s.id, from, to, None).await,
                Err(super::RepoError::InvalidArgument(_))
            ),
            "{from:?} into {to:?} is refused"
        );
    }
    drop(conn);
    // Nothing changed.
    assert_eq!(
        role::roles_of(&pool, p.id).await.unwrap(),
        vec![role::RoleAssignment {
            role: Role::Employee,
            site_id: Some(s.id),
        }]
    );
}

#[sqlx::test(migrations = "../../migrations")]
async fn a_school_may_set_its_own_follow_up_period(pool: PgPool) {
    let (k, _) = keys();
    let s = site::create_site(&pool, &k, &site_input("School A"))
        .await
        .unwrap();
    assert_eq!(s.follow_up_period, None);
    site::set_follow_up_period(&pool, s.id, Some(FollowUpPeriod::TwoWeeks))
        .await
        .unwrap();
    let own = site::get_site(&pool, &k, s.id).await.unwrap().unwrap();
    assert_eq!(own.follow_up_period, Some(FollowUpPeriod::TwoWeeks));
    site::set_follow_up_period(&pool, s.id, None).await.unwrap();
    let cleared = site::get_site(&pool, &k, s.id).await.unwrap().unwrap();
    assert_eq!(cleared.follow_up_period, None);
    assert!(matches!(
        site::set_follow_up_period(&pool, Uuid::new_v4(), None)
            .await
            .unwrap_err(),
        super::RepoError::NotFound
    ));
    // The database refuses a value outside the three periods.
    assert!(
        sqlx::query("UPDATE site SET follow_up_period = 'daily'")
            .execute(&pool)
            .await
            .is_err()
    );
}

#[sqlx::test(migrations = "../../migrations")]
async fn site_signal_overrides_are_stored_and_read_without_decryption(pool: PgPool) {
    let (k, b) = keys();
    let own_time = NaiveTime::from_hms_opt(9, 15, 0);
    let plain = site::create_site(&pool, &k, &site_input("School A"))
        .await
        .unwrap();
    assert_eq!(plain.overrides(), SignalOverrides::default());
    site::set_signals(
        &pool,
        plain.id,
        SignalOverrides {
            missing_start_off: false,
            missing_start_after: own_time,
            missing_stop_after_minutes: Some(600),
            difference_margin_minutes: Some(5),
        },
    )
    .await
    .unwrap();
    let own = site::get_site(&pool, &k, plain.id).await.unwrap().unwrap();
    assert_eq!(own.missing_start_after, own_time);
    assert_eq!(own.missing_stop_after_minutes, Some(600));
    assert_eq!(own.difference_margin_minutes, Some(5));
    assert_eq!(
        site::signal_overrides(&pool).await.unwrap()[&plain.id],
        own.overrides()
    );
    // A school may switch the start signal off, but not be off and have a time as well.
    site::set_signals(
        &pool,
        plain.id,
        SignalOverrides {
            missing_start_off: true,
            ..SignalOverrides::default()
        },
    )
    .await
    .unwrap();
    assert!(
        site::get_site(&pool, &k, plain.id)
            .await
            .unwrap()
            .unwrap()
            .missing_start_off
    );
    assert!(
        site::set_signals(
            &pool,
            plain.id,
            SignalOverrides {
                missing_start_off: true,
                missing_start_after: own_time,
                ..SignalOverrides::default()
            },
        )
        .await
        .is_err()
    );
    // A time with seconds, or a stop time out of range, is refused by the database.
    assert!(
        site::set_signals(
            &pool,
            plain.id,
            SignalOverrides {
                missing_start_after: NaiveTime::from_hms_opt(9, 15, 30),
                ..SignalOverrides::default()
            },
        )
        .await
        .is_err()
    );
    assert!(
        site::set_signals(
            &pool,
            plain.id,
            SignalOverrides {
                missing_stop_after_minutes: Some(0),
                ..SignalOverrides::default()
            },
        )
        .await
        .is_err()
    );
    assert!(
        site::set_signals(
            &pool,
            plain.id,
            SignalOverrides {
                difference_margin_minutes: Some(61),
                ..SignalOverrides::default()
            },
        )
        .await
        .is_err()
    );
    // Clearing both overrides returns to the organisation's values.
    site::set_signals(&pool, plain.id, SignalOverrides::default())
        .await
        .unwrap();
    let cleared = site::get_site(&pool, &k, plain.id).await.unwrap().unwrap();
    assert_eq!(cleared.overrides(), SignalOverrides::default());
    assert!(matches!(
        site::set_signals(&pool, Uuid::new_v4(), SignalOverrides::default())
            .await
            .unwrap_err(),
        super::RepoError::NotFound
    ));
    // Plain id reads.
    let ids = site::active_ids(&pool).await.unwrap();
    assert_eq!(ids, vec![plain.id]);
    let other = person::create_person(&pool, &k, &b, "Bob Employee", None)
        .await
        .unwrap()
        .id;
    role::assign(&pool, other, Role::Employee, Some(plain.id), None)
        .await
        .unwrap();
    assert_eq!(
        person::ids_for_sites(&pool, &[plain.id]).await.unwrap(),
        vec![other]
    );
    assert!(person::ids_for_sites(&pool, &[]).await.unwrap().is_empty());
    let created = person::created_at(&pool, &[other, Uuid::new_v4()])
        .await
        .unwrap();
    assert!(created.contains_key(&other) && created.len() == 1);
    // The organisation's stop time is saved inside a transaction like its audit row.
    let mut tx = pool.begin().await.unwrap();
    settings::update_signals(
        &mut *tx,
        &SignalSettings {
            missing_start_after: None,
            missing_stop_after_minutes: 90,
            difference_margin_minutes: 0,
        },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(
        settings::get_settings(&pool).await.unwrap().signals,
        SignalSettings {
            missing_start_after: None,
            missing_stop_after_minutes: 90,
            difference_margin_minutes: 0,
        }
    );
}

#[sqlx::test(migrations = "../../migrations")]
async fn roles_assign_revoke_duplicate(pool: PgPool) {
    let (k, b) = keys();
    let s = site::create_site(&pool, &k, &site_input("A"))
        .await
        .unwrap();
    let s2 = site::create_site(&pool, &k, &site_input("B"))
        .await
        .unwrap();
    let p = person::create_person(&pool, &k, &b, "Mgr", None)
        .await
        .unwrap();

    assert!(
        role::assign(&pool, p.id, Role::Manager, Some(s.id), None)
            .await
            .unwrap()
    );
    assert!(
        !role::assign(&pool, p.id, Role::Manager, Some(s.id), None)
            .await
            .unwrap()
    );
    assert!(
        role::assign(&pool, p.id, Role::Employee, Some(s2.id), None)
            .await
            .unwrap()
    );
    assert!(
        role::assign(&pool, p.id, Role::Admin, Some(s.id), None)
            .await
            .is_err()
    );
    assert!(
        role::assign(&pool, p.id, Role::Manager, None, None)
            .await
            .is_err()
    );

    assert_eq!(role::managed_sites(&pool, p.id).await.unwrap(), vec![s.id]);
    assert_eq!(
        role::employee_sites(&pool, p.id).await.unwrap(),
        vec![s2.id]
    );
    assert!(!role::is_admin(&pool, p.id).await.unwrap());
    assert_eq!(role::roles_of(&pool, p.id).await.unwrap().len(), 2);

    assert!(
        role::assign(&pool, p.id, Role::Admin, None, None)
            .await
            .unwrap()
    );
    assert!(role::is_admin(&pool, p.id).await.unwrap());
    assert!(role::revoke(&pool, p.id, Role::Admin, None).await.unwrap());
    assert!(!role::revoke(&pool, p.id, Role::Admin, None).await.unwrap());
    assert!(!role::is_admin(&pool, p.id).await.unwrap());
    assert!(
        role::assign(&pool, p.id, Role::Hr, Some(s.id), None)
            .await
            .is_err()
    );
    assert!(
        role::assign(&pool, p.id, Role::Hr, None, None)
            .await
            .unwrap()
    );
    assert!(
        !role::assign(&pool, p.id, Role::Hr, None, None)
            .await
            .unwrap()
    );
    assert!(!role::is_admin(&pool, p.id).await.unwrap());
    assert!(role::revoke(&pool, p.id, Role::Hr, None).await.unwrap());
    assert!(
        role::revoke(&pool, p.id, Role::Manager, Some(s.id))
            .await
            .unwrap()
    );
    assert!(role::managed_sites(&pool, p.id).await.unwrap().is_empty());
}

#[test]
fn role_strings_match_db() {
    for (r, s) in [
        (Role::Employee, "employee"),
        (Role::Manager, "manager"),
        (Role::Hr, "hr"),
        (Role::Admin, "admin"),
    ] {
        assert_eq!(r.as_str(), s);
        assert_eq!(s.parse::<Role>().unwrap(), r);
    }
    assert!("janitor".parse::<Role>().is_err());
}

#[sqlx::test(migrations = "../../migrations")]
async fn audit_records_ids_and_field_names(pool: PgPool) {
    let actor = Uuid::new_v4();
    let entity = Uuid::new_v4();
    audit::record(
        &pool,
        Some(actor),
        "person.update",
        "person",
        Some(entity),
        &["display_name", "active"],
    )
    .await
    .unwrap();
    let (a, e, f): (Option<Uuid>, Option<Uuid>, Vec<String>) = sqlx::query_as(
        "SELECT actor_id, entity_id, changed_fields FROM audit_log WHERE entity = 'person'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((a, e), (Some(actor), Some(entity)));
    assert_eq!(f, ["display_name", "active"]);
}

#[sqlx::test(migrations = "../../migrations")]
async fn settings_default_row_created_once(pool: PgPool) {
    let s = settings::get_settings(&pool).await.unwrap();
    assert_eq!(s.retention_days, 31);
    assert_eq!(s.zone, domain::ZoneConfig::default());
    settings::get_settings(&pool).await.unwrap();
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM organisation_settings")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(n, 1);
}

#[test]
fn crypto_ext_round_trip_and_binding() {
    let (k, _) = keys();
    let id = Uuid::new_v4();
    let blob = crate::crypto_ext::seal_str(&k, "person", "display_name", id, "Jan").unwrap();
    assert_eq!(
        crate::crypto_ext::open_str(&k, "person", "display_name", id, &blob).unwrap(),
        "Jan"
    );
    assert!(crate::crypto_ext::open_str(&k, "person", "email", id, &blob).is_err());
    assert!(
        crate::crypto_ext::open_str(&k, "person", "display_name", Uuid::new_v4(), &blob).is_err()
    );
}

fn ra(role: Role, site: Option<Uuid>) -> role::RoleAssignment {
    role::RoleAssignment {
        role,
        site_id: site,
    }
}

#[test]
fn scope_from_roles_cases() {
    let p = Uuid::new_v4();
    let (s1, s2) = (Uuid::new_v4(), Uuid::new_v4());
    assert!(scope_from_roles(p, &[]).is_none());
    assert!(scope_from_roles(p, &[ra(Role::Employee, Some(s1))]).is_none());

    let m = scope_from_roles(
        p,
        &[ra(Role::Manager, Some(s1)), ra(Role::Employee, Some(s2))],
    )
    .unwrap();
    assert_eq!(m.kind, ScopeKind::Manager);
    assert_eq!(m.site_ids, vec![s1]);
    assert_eq!(m.person_id, p);

    let a = scope_from_roles(p, &[ra(Role::Admin, None)]).unwrap();
    assert!(a.is_admin() && a.site_ids.is_empty());

    let h = scope_from_roles(p, &[ra(Role::Hr, None), ra(Role::Employee, Some(s1))]).unwrap();
    assert!(h.is_hr() && !h.is_admin() && h.site_ids.is_empty());
    // A manager who is also HR keeps the managed sites but reaches every site as HR.
    let hm = scope_from_roles(p, &[ra(Role::Manager, Some(s1)), ra(Role::Hr, None)]).unwrap();
    assert_eq!(hm.kind, ScopeKind::Hr);
    assert_eq!(hm.site_ids, vec![s1]);
    // Admin outranks HR.
    let ah = scope_from_roles(p, &[ra(Role::Hr, None), ra(Role::Admin, None)]).unwrap();
    assert_eq!(ah.kind, ScopeKind::Admin);
}

fn scope(kind: ScopeKind, sites: Vec<Uuid>) -> StaffScope {
    StaffScope {
        person_id: Uuid::new_v4(),
        kind,
        site_ids: sites,
        steering_group_ids: vec![],
    }
}

#[test]
fn scope_capabilities_per_kind() {
    let s1 = Uuid::new_v4();
    let admin = scope(ScopeKind::Admin, vec![]);
    let hr = scope(ScopeKind::Hr, vec![]);
    let mgr = scope(ScopeKind::Manager, vec![s1]);
    assert!(admin.can_view_all_sites() && hr.can_view_all_sites() && !mgr.can_view_all_sites());
    assert!(admin.can_manage_settings() && !hr.can_manage_settings() && !mgr.can_manage_settings());
    for role in [Role::Employee, Role::Manager, Role::Hr, Role::Admin] {
        assert!(admin.can_grant_role(role), "admin grants {role:?}");
    }
    assert!(hr.can_grant_role(Role::Employee) && hr.can_grant_role(Role::Manager));
    assert!(!hr.can_grant_role(Role::Hr) && !hr.can_grant_role(Role::Admin));
    assert!(mgr.can_grant_role(Role::Employee));
    assert!(!mgr.can_grant_role(Role::Manager));
    assert!(!mgr.can_grant_role(Role::Hr) && !mgr.can_grant_role(Role::Admin));
}

#[test]
fn scope_allows_sites_cases() {
    let (s1, s2) = (Uuid::new_v4(), Uuid::new_v4());
    let mgr = scope(ScopeKind::Manager, vec![s1]);
    let admin = scope(ScopeKind::Admin, vec![]);
    let hr = scope(ScopeKind::Hr, vec![]);
    assert!(scope_allows_sites(&mgr, &[s2, s1]));
    assert!(!scope_allows_sites(&mgr, &[s2]));
    assert!(!scope_allows_sites(&mgr, &[]));
    assert!(scope_allows_sites(&admin, &[]));
    assert!(scope_allows_sites(&hr, &[]));
}

#[sqlx::test(migrations = "../../migrations")]
async fn days_off_are_listed_by_range_and_site_and_can_be_deleted(pool: PgPool) {
    use super::day_off;
    use chrono::NaiveDate;

    let (k, b) = keys();
    let by = person::create_person(&pool, &k, &b, "Ada Admin", None)
        .await
        .unwrap()
        .id;
    let site_a = site::create_site(&pool, &k, &site_input("School A"))
        .await
        .unwrap()
        .id;
    let site_b = site::create_site(&pool, &k, &site_input("School B"))
        .await
        .unwrap()
        .id;
    let day = |m, d| NaiveDate::from_ymd_opt(2026, m, d).unwrap();
    let all = day_off::create(
        &pool,
        None,
        day(12, 24),
        NaiveDate::from_ymd_opt(2027, 1, 2).unwrap(),
        "Kerstvakantie",
        by,
    )
    .await
    .unwrap();
    let only_a = day_off::create(
        &pool,
        Some(site_a),
        day(12, 28),
        day(12, 28),
        "Studiedag",
        by,
    )
    .await
    .unwrap();
    assert_eq!(all.site_id, None);

    let in_week = day_off::between(&pool, day(12, 28), day(12, 30))
        .await
        .unwrap();
    assert_eq!(in_week.len(), 2);
    let for_b = day_off::for_site(&pool, site_b, day(12, 28), day(12, 28))
        .await
        .unwrap();
    assert_eq!(for_b.iter().map(|r| r.id).collect::<Vec<_>>(), vec![all.id]);
    let for_a = day_off::for_site(&pool, site_a, day(12, 28), day(12, 28))
        .await
        .unwrap();
    assert_eq!(for_a.len(), 2);
    assert!(
        day_off::between(&pool, day(3, 1), day(3, 5))
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        day_off::list_since(&pool, day(12, 29)).await.unwrap().len(),
        1
    );

    assert!(day_off::delete(&pool, only_a.id).await.unwrap());
    assert!(!day_off::delete(&pool, only_a.id).await.unwrap());
    assert_eq!(
        day_off::list_since(&pool, day(1, 1)).await.unwrap().len(),
        1
    );
}

#[sqlx::test(migrations = "../../migrations")]
async fn the_database_refuses_a_day_off_that_is_backwards_too_long_or_unnamed(pool: PgPool) {
    use super::day_off;
    use chrono::NaiveDate;

    let (k, b) = keys();
    let by = person::create_person(&pool, &k, &b, "Ada Admin", None)
        .await
        .unwrap()
        .id;
    let day = |m, d| NaiveDate::from_ymd_opt(2026, m, d).unwrap();
    assert!(
        day_off::create(&pool, None, day(5, 2), day(5, 1), "Achterstevoren", by)
            .await
            .is_err()
    );
    assert!(
        day_off::create(&pool, None, day(1, 1), day(1, 1), "x", by)
            .await
            .is_err()
    );
    assert!(
        day_off::create(&pool, None, day(1, 1), day(1, 1), &"x".repeat(81), by)
            .await
            .is_err()
    );
    // A whole year is allowed; one day more is not.
    assert!(
        day_off::create(&pool, None, day(1, 1), day(12, 31), "Heel het jaar", by)
            .await
            .is_ok()
    );
    assert!(
        day_off::create(
            &pool,
            None,
            day(1, 1),
            NaiveDate::from_ymd_opt(2027, 1, 2).unwrap(),
            "Te lang",
            by
        )
        .await
        .is_err()
    );
}

#[sqlx::test(migrations = "../../migrations")]
async fn site_groups_hold_sites_and_refuse_a_taken_name(pool: PgPool) {
    let (k, _) = keys();
    let a = site::create_site(&pool, &k, &site_input("Campus Noord"))
        .await
        .unwrap();
    let b = site::create_site(&pool, &k, &site_input("Campus Zuid"))
        .await
        .unwrap();
    let group = site_group::create(&pool, "Scholengroep Voorbeeld", Some("KP-9"))
        .await
        .unwrap();
    assert_eq!(group.cost_centre.as_deref(), Some("KP-9"));
    assert!(matches!(
        site_group::create(&pool, "scholengroep voorbeeld", None).await,
        Err(super::RepoError::Taken("name"))
    ));

    site_group::set_site_group(&pool, a.id, Some(group.id))
        .await
        .unwrap();
    site_group::set_site_group(&pool, b.id, Some(group.id))
        .await
        .unwrap();
    assert_eq!(
        site_group::site_ids(&pool, group.id, true)
            .await
            .unwrap()
            .len(),
        2
    );
    site::update_site(
        &pool,
        &k,
        b.id,
        &SiteInput {
            active: false,
            ..site_input("Campus Zuid")
        },
    )
    .await
    .unwrap();
    assert_eq!(
        site_group::site_ids(&pool, group.id, true).await.unwrap(),
        vec![a.id]
    );
    let by_site = site_group::groups_by_site(&pool).await.unwrap();
    assert_eq!(by_site[&a.id].name, "Scholengroep Voorbeeld");
    assert!(
        site_group::memberships(&pool, false)
            .await
            .unwrap()
            .contains(&(group.id, b.id))
    );
    assert!(
        !site_group::memberships(&pool, true)
            .await
            .unwrap()
            .contains(&(group.id, b.id))
    );

    let renamed = site_group::update(&pool, group.id, "Scholengroep Noord", None)
        .await
        .unwrap();
    assert_eq!(
        (renamed.name.as_str(), renamed.cost_centre),
        ("Scholengroep Noord", None)
    );
    assert!(matches!(
        site_group::update(&pool, Uuid::new_v4(), "Iets", None).await,
        Err(super::RepoError::NotFound)
    ));

    // Not while it has sites.
    let mut conn = pool.acquire().await.unwrap();
    assert_eq!(
        site_group::delete(&mut conn, group.id).await.unwrap(),
        DeleteOutcome::NotEmpty
    );
    drop(conn);
    for id in [a.id, b.id] {
        site_group::set_site_group(&pool, id, None).await.unwrap();
    }
    assert!(matches!(
        site_group::set_site_group(&pool, a.id, Some(Uuid::new_v4())).await,
        Err(super::RepoError::NotFound)
    ));
    let mut conn = pool.acquire().await.unwrap();
    assert_eq!(
        site_group::delete(&mut conn, group.id).await.unwrap(),
        DeleteOutcome::Deleted
    );
    assert_eq!(
        site_group::delete(&mut conn, group.id).await.unwrap(),
        DeleteOutcome::NotFound
    );
    drop(conn);
    assert!(site_group::get(&pool, group.id).await.unwrap().is_none());
}
