//! The organisation's catalogues: time kinds (absences, overtime, planned extra work) and
//! activities. Anyone on the staff reads them (the calendar and the day screens show them);
//! admins change them. Plain configuration, no personal data. Every change writes an audit row
//! with the field names only. A conflict names what clashed: `key`, `in_use` or `one_accrue`.

use domain::{catalogue_key, catalogue_label, colour, cost_centre, export_code};
use sqlx::PgConnection;
use store::repo::role::StaffScope;
use store::repo::time_kind::{self, TimeKind, TimeKindInput};
use store::repo::{RepoError, activity};
use uuid::Uuid;

use super::staff::{Result, StaffEnv, StaffError, audit, begin, commit, require_admin};
use crate::api::catalogues::{ActivityDto, ActivityFormDto, TimeKindDto, TimeKindFormDto};

/// A repository result where a taken key or a second accrual kind is a conflict.
fn stored<T>(row: std::result::Result<T, RepoError>) -> Result<T> {
    match row {
        Ok(row) => Ok(row),
        Err(RepoError::Taken(what)) => Err(StaffError::Conflict(what)),
        Err(e) => Err(e.into()),
    }
}

fn valid_key(key: &str) -> Result<String> {
    catalogue_key(key).ok_or(StaffError::Invalid("key"))
}

fn valid_label(label: &str) -> Result<String> {
    catalogue_label(label).ok_or(StaffError::Invalid("label"))
}

fn valid_colour(value: &str) -> Result<String> {
    colour(value).ok_or(StaffError::Invalid("colour"))
}

/// An optional value: blank means none, anything else must pass `check`.
fn optional(
    value: Option<&str>,
    check: fn(&str) -> Option<String>,
    what: &'static str,
) -> Result<Option<String>> {
    match value.map(str::trim).filter(|v| !v.is_empty()) {
        None => Ok(None),
        Some(v) => check(v).map(Some).ok_or(StaffError::Invalid(what)),
    }
}

fn kind_input(form: &TimeKindFormDto) -> Result<TimeKindInput> {
    // Pay and who enters only mean something for absences and overtime taken: the other
    // categories always carry the defaults, so a stored row never says more than it means.
    let (pay, entered_by) = if form.category.has_pay_and_entry() {
        (form.pay, form.entered_by)
    } else {
        Default::default()
    };
    Ok(TimeKindInput {
        label: valid_label(&form.label)?,
        colour: valid_colour(&form.colour)?,
        category: form.category,
        export_code: optional(form.export_code.as_deref(), export_code, "export_code")?,
        pay,
        entered_by,
        exported: form.exported,
        sort_order: form.sort_order,
    })
}

fn kind_dto(kind: TimeKind, in_use: bool) -> TimeKindDto {
    TimeKindDto {
        id: kind.id,
        key: kind.key,
        label: kind.label,
        colour: kind.colour,
        category: kind.category,
        export_code: kind.export_code,
        pay: kind.pay,
        entered_by: kind.entered_by,
        exported: kind.exported,
        sort_order: kind.sort_order,
        active: kind.active,
        in_use,
    }
}

/// The names of the fields that differ, for the audit row.
fn changed_fields(checks: [(&'static str, bool); 8]) -> Vec<&'static str> {
    checks
        .into_iter()
        .filter_map(|(field, changed)| changed.then_some(field))
        .collect()
}

fn kind_changes(current: &TimeKind, input: &TimeKindInput) -> Vec<&'static str> {
    changed_fields([
        ("label", current.label != input.label),
        ("colour", current.colour != input.colour),
        ("category", current.category != input.category),
        ("export_code", current.export_code != input.export_code),
        ("pay", current.pay != input.pay),
        ("entered_by", current.entered_by != input.entered_by),
        ("exported", current.exported != input.exported),
        ("sort_order", current.sort_order != input.sort_order),
    ])
}

async fn kind_in_use(conn: &mut PgConnection, id: Uuid) -> Result<bool> {
    Ok(time_kind::used_ids(conn).await?.contains(&id))
}

/// Every time kind in display order, deactivated ones included. Any staff member.
pub async fn list_time_kinds(env: &StaffEnv<'_>) -> Result<Vec<TimeKindDto>> {
    let used = time_kind::used_ids(env.pool).await?;
    Ok(time_kind::list(env.pool, false)
        .await?
        .into_iter()
        .map(|kind| {
            let in_use = used.contains(&kind.id);
            kind_dto(kind, in_use)
        })
        .collect())
}

/// Admins only. A taken key is `Conflict("key")`; a second active accrual kind is
/// `Conflict("one_accrue")`.
pub async fn create_time_kind(
    env: &StaffEnv<'_>,
    scope: &StaffScope,
    form: TimeKindFormDto,
) -> Result<TimeKindDto> {
    require_admin(scope)?;
    let key = valid_key(&form.key)?;
    let input = kind_input(&form)?;
    let mut tx = begin(env).await?;
    // A conflict aborts the statement; the transaction is dropped (rolled back) then.
    let made = stored(time_kind::create(&mut *tx, &key, &input).await)?;
    audit(
        &mut *tx,
        scope,
        "time_kind.created",
        "time_kind",
        made.id,
        &[
            "key",
            "label",
            "colour",
            "category",
            "export_code",
            "pay",
            "entered_by",
            "exported",
            "sort_order",
        ],
    )
    .await?;
    commit(tx).await?;
    Ok(kind_dto(made, false))
}

/// Admins only. Replaces every field but the key; only the fields that really change reach the
/// audit log, and an identical request writes nothing. The category of a kind that is in use
/// cannot change (`Conflict("in_use")`).
pub async fn update_time_kind(
    env: &StaffEnv<'_>,
    scope: &StaffScope,
    id: Uuid,
    form: TimeKindFormDto,
) -> Result<TimeKindDto> {
    require_admin(scope)?;
    let input = kind_input(&form)?;
    let mut tx = begin(env).await?;
    let current = time_kind::get(&mut *tx, id)
        .await?
        .ok_or(StaffError::NotFound)?;
    let in_use = kind_in_use(&mut tx, id).await?;
    let changed = kind_changes(&current, &input);
    if changed.is_empty() {
        return Ok(kind_dto(current, in_use));
    }
    if in_use && changed.contains(&"category") {
        return Err(StaffError::Conflict("in_use"));
    }
    let updated = stored(time_kind::update(&mut *tx, id, &input).await)?;
    audit(
        &mut *tx,
        scope,
        "time_kind.updated",
        "time_kind",
        id,
        &changed,
    )
    .await?;
    commit(tx).await?;
    Ok(kind_dto(updated, in_use))
}

/// Admins only. A deactivated kind keeps its uses; it only cannot be chosen any more. Activating
/// a second accrual kind is `Conflict("one_accrue")`.
pub async fn set_time_kind_active(
    env: &StaffEnv<'_>,
    scope: &StaffScope,
    id: Uuid,
    active: bool,
) -> Result<TimeKindDto> {
    require_admin(scope)?;
    let mut tx = begin(env).await?;
    let saved = stored(time_kind::set_active(&mut *tx, id, active).await)?;
    let action = if active {
        "time_kind.activated"
    } else {
        "time_kind.deactivated"
    };
    audit(&mut *tx, scope, action, "time_kind", id, &["active"]).await?;
    let in_use = kind_in_use(&mut tx, id).await?;
    commit(tx).await?;
    Ok(kind_dto(saved, in_use))
}

fn activity_input(form: &ActivityFormDto) -> Result<activity::ActivityInput> {
    Ok(activity::ActivityInput {
        label: valid_label(&form.label)?,
        colour: valid_colour(&form.colour)?,
        cost_centre: optional(form.cost_centre.as_deref(), cost_centre, "cost_centre")?,
        sort_order: form.sort_order,
    })
}

fn activity_dto(a: activity::Activity) -> ActivityDto {
    ActivityDto {
        id: a.id,
        key: a.key,
        label: a.label,
        colour: a.colour,
        cost_centre: a.cost_centre,
        sort_order: a.sort_order,
        active: a.active,
    }
}

/// Every activity in display order, deactivated ones included. Any staff member.
pub async fn list_activities(env: &StaffEnv<'_>) -> Result<Vec<ActivityDto>> {
    Ok(activity::list(env.pool, false)
        .await?
        .into_iter()
        .map(activity_dto)
        .collect())
}

/// Admins only. A taken key is `Conflict("key")`.
pub async fn create_activity(
    env: &StaffEnv<'_>,
    scope: &StaffScope,
    form: ActivityFormDto,
) -> Result<ActivityDto> {
    require_admin(scope)?;
    let key = valid_key(&form.key)?;
    let input = activity_input(&form)?;
    let mut tx = begin(env).await?;
    let made = stored(activity::create(&mut *tx, &key, &input).await)?;
    audit(
        &mut *tx,
        scope,
        "activity.created",
        "activity",
        made.id,
        &["key", "label", "colour", "cost_centre", "sort_order"],
    )
    .await?;
    commit(tx).await?;
    Ok(activity_dto(made))
}

/// Admins only. Replaces every field but the key; only the fields that really change reach the
/// audit log, and an identical request writes nothing.
pub async fn update_activity(
    env: &StaffEnv<'_>,
    scope: &StaffScope,
    id: Uuid,
    form: ActivityFormDto,
) -> Result<ActivityDto> {
    require_admin(scope)?;
    let input = activity_input(&form)?;
    let mut tx = begin(env).await?;
    let current = activity::get(&mut *tx, id)
        .await?
        .ok_or(StaffError::NotFound)?;
    let changed: Vec<&str> = [
        ("label", current.label != input.label),
        ("colour", current.colour != input.colour),
        ("cost_centre", current.cost_centre != input.cost_centre),
        ("sort_order", current.sort_order != input.sort_order),
    ]
    .into_iter()
    .filter_map(|(field, changed)| changed.then_some(field))
    .collect();
    if changed.is_empty() {
        return Ok(activity_dto(current));
    }
    let updated = stored(activity::update(&mut *tx, id, &input).await)?;
    audit(
        &mut *tx,
        scope,
        "activity.updated",
        "activity",
        id,
        &changed,
    )
    .await?;
    commit(tx).await?;
    Ok(activity_dto(updated))
}

/// Admins only. A deactivated activity keeps its uses; it only cannot be chosen any more.
pub async fn set_activity_active(
    env: &StaffEnv<'_>,
    scope: &StaffScope,
    id: Uuid,
    active: bool,
) -> Result<ActivityDto> {
    require_admin(scope)?;
    let mut tx = begin(env).await?;
    let saved = stored(activity::set_active(&mut *tx, id, active).await)?;
    let action = if active {
        "activity.activated"
    } else {
        "activity.deactivated"
    };
    audit(&mut *tx, scope, action, "activity", id, &["active"]).await?;
    commit(tx).await?;
    Ok(activity_dto(saved))
}

#[cfg(test)]
mod tests {
    use chrono::NaiveDate;
    use crypto::{BlindIndexKey, DataKeys, generate_key_line};
    use domain::{EnteredBy, KindCategory, Pay};
    use sqlx::PgPool;
    use store::repo::role::{self, Role};
    use store::repo::{day_off, person};

    use super::*;

    struct Keys(DataKeys, BlindIndexKey);

    fn keys() -> Keys {
        Keys(
            DataKeys::parse(&generate_key_line(1)).unwrap(),
            BlindIndexKey::parse(&generate_key_line(1)).unwrap(),
        )
    }

    fn staff_env<'a>(pool: &'a PgPool, k: &'a Keys) -> StaffEnv<'a> {
        StaffEnv {
            pool,
            keys: &k.0,
            blind: &k.1,
            app_origin: "https://tijd.example.org",
        }
    }

    async fn scope_with(pool: &PgPool, k: &Keys, name: &str, role: Role) -> StaffScope {
        let id = person::create_person(pool, &k.0, &k.1, name, None)
            .await
            .unwrap()
            .id;
        // A manager belongs to a site; admins and HR work organisation-wide. Employees have no
        // staff scope at all: the staff session refuses them before these functions run.
        let site_id = match role {
            Role::Admin | Role::Hr => None,
            _ => Some(
                store::repo::site::create_site(
                    pool,
                    &k.0,
                    &store::repo::site::SiteInput {
                        name: format!("School of {name}"),
                        address: None,
                        lat: Some(51.0),
                        lng: Some(4.0),
                        radius_m: 120.0,
                        break_minutes: 30,
                        break_after_minutes: 360,
                        zone_policy: store::repo::site::ZonePolicy::Flag,
                        active: true,
                    },
                )
                .await
                .unwrap()
                .id,
            ),
        };
        role::assign(pool, id, role, site_id, None).await.unwrap();
        role::scope_from_roles(id, &role::roles_of(pool, id).await.unwrap()).unwrap()
    }

    fn kind_form(key: &str, category: KindCategory) -> TimeKindFormDto {
        TimeKindFormDto {
            key: key.to_string(),
            label: "Sick".to_string(),
            colour: "#A1B2C3".to_string(),
            category,
            export_code: Some(" X1 ".to_string()),
            pay: Pay::Leave,
            entered_by: EnteredBy::Employee,
            exported: true,
            sort_order: 3,
        }
    }

    fn activity_form(key: &str) -> ActivityFormDto {
        ActivityFormDto {
            key: key.to_string(),
            label: "Supervision".to_string(),
            colour: "#00ff00".to_string(),
            cost_centre: Some(" 4100 ".to_string()),
            sort_order: 1,
        }
    }

    async fn audit_rows(pool: &PgPool) -> Vec<(String, Vec<String>)> {
        sqlx::query_as("SELECT action, changed_fields FROM audit_log ORDER BY at, id")
            .fetch_all(pool)
            .await
            .unwrap()
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn only_admins_change_catalogues_and_every_staff_member_reads_them(pool: PgPool) {
        let k = keys();
        let e = staff_env(&pool, &k);
        let admin = scope_with(&pool, &k, "Anna Admin", Role::Admin).await;
        let kind = create_time_kind(&e, &admin, kind_form("sick", KindCategory::Absence))
            .await
            .unwrap();
        let act = create_activity(&e, &admin, activity_form("supervision"))
            .await
            .unwrap();
        for (name, role) in [("Hanna HR", Role::Hr), ("Mieke Manager", Role::Manager)] {
            let who = scope_with(&pool, &k, name, role).await;
            assert_eq!(
                create_time_kind(&e, &who, kind_form("other", KindCategory::Absence)).await,
                Err(StaffError::Forbidden)
            );
            assert_eq!(
                update_time_kind(&e, &who, kind.id, kind_form("sick", KindCategory::Absence)).await,
                Err(StaffError::Forbidden)
            );
            assert_eq!(
                set_time_kind_active(&e, &who, kind.id, false).await,
                Err(StaffError::Forbidden)
            );
            assert_eq!(
                create_activity(&e, &who, activity_form("other")).await,
                Err(StaffError::Forbidden)
            );
            assert_eq!(
                update_activity(&e, &who, act.id, activity_form("supervision")).await,
                Err(StaffError::Forbidden)
            );
            assert_eq!(
                set_activity_active(&e, &who, act.id, false).await,
                Err(StaffError::Forbidden)
            );
        }
        // Reading needs no scope here: the server function only requires a staff session.
        assert_eq!(list_time_kinds(&e).await.unwrap(), vec![kind]);
        assert_eq!(list_activities(&e).await.unwrap(), vec![act]);
        assert_eq!(audit_rows(&pool).await.len(), 2, "refusals write nothing");
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_kind_is_validated_normalised_and_audited_by_field_name(pool: PgPool) {
        let k = keys();
        let e = staff_env(&pool, &k);
        let admin = scope_with(&pool, &k, "Anna Admin", Role::Admin).await;
        let made = create_time_kind(&e, &admin, kind_form(" sick ", KindCategory::Absence))
            .await
            .unwrap();
        assert_eq!(made.key, "sick");
        assert_eq!(made.colour, "#a1b2c3");
        assert_eq!(made.export_code.as_deref(), Some("X1"));
        assert_eq!(
            (made.pay, made.entered_by),
            (Pay::Leave, EnteredBy::Employee)
        );
        assert!(made.active && !made.in_use);

        let bad = |f: fn(&mut TimeKindFormDto)| {
            let mut form = kind_form("k", KindCategory::Absence);
            f(&mut form);
            form
        };
        for (form, what) in [
            (bad(|f| f.key = "Sick".into()), "key"),
            (bad(|f| f.label = " ".into()), "label"),
            (bad(|f| f.colour = "red".into()), "colour"),
            (bad(|f| f.export_code = Some("a b".into())), "export_code"),
        ] {
            assert_eq!(
                create_time_kind(&e, &admin, form).await,
                Err(StaffError::Invalid(what))
            );
        }
        // A blank export code is none.
        let mut blank = kind_form("blank", KindCategory::Absence);
        blank.export_code = Some("  ".into());
        assert_eq!(
            create_time_kind(&e, &admin, blank)
                .await
                .unwrap()
                .export_code,
            None
        );

        // Pay and entered_by only count for absences and overtime taken.
        let extra = create_time_kind(&e, &admin, kind_form("extra", KindCategory::PlannedExtra))
            .await
            .unwrap();
        assert_eq!(
            (extra.pay, extra.entered_by),
            (Pay::Paid, EnteredBy::Manager)
        );

        // An identical update writes nothing; a change is audited by field name only.
        let before = audit_rows(&pool).await.len();
        let same = update_time_kind(
            &e,
            &admin,
            made.id,
            kind_form("ignored", KindCategory::Absence),
        )
        .await
        .unwrap();
        assert_eq!(same.key, "sick");
        assert_eq!(audit_rows(&pool).await.len(), before);
        let mut change = kind_form("sick", KindCategory::Absence);
        change.label = "Sickness".into();
        change.sort_order = 9;
        let changed = update_time_kind(&e, &admin, made.id, change).await.unwrap();
        assert_eq!(
            (changed.label.as_str(), changed.sort_order),
            ("Sickness", 9)
        );
        assert_eq!(
            update_time_kind(
                &e,
                &admin,
                Uuid::new_v4(),
                kind_form("k", KindCategory::Absence)
            )
            .await,
            Err(StaffError::NotFound)
        );
        let last = audit_rows(&pool).await.pop().unwrap();
        assert_eq!(
            last,
            (
                "time_kind.updated".into(),
                vec!["label".into(), "sort_order".into()]
            )
        );
        let dump = format!("{:?}", audit_rows(&pool).await);
        assert!(!dump.contains("Sick") && !dump.contains("X1"), "{dump}");
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_taken_key_is_a_conflict_named_key(pool: PgPool) {
        let k = keys();
        let e = staff_env(&pool, &k);
        let admin = scope_with(&pool, &k, "Anna Admin", Role::Admin).await;
        create_time_kind(&e, &admin, kind_form("sick", KindCategory::Absence))
            .await
            .unwrap();
        assert_eq!(
            create_time_kind(&e, &admin, kind_form("sick", KindCategory::PlannedExtra)).await,
            Err(StaffError::Conflict("key"))
        );
        create_activity(&e, &admin, activity_form("supervision"))
            .await
            .unwrap();
        assert_eq!(
            create_activity(&e, &admin, activity_form("supervision")).await,
            Err(StaffError::Conflict("key"))
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn at_most_one_accrual_kind_is_active(pool: PgPool) {
        let k = keys();
        let e = staff_env(&pool, &k);
        let admin = scope_with(&pool, &k, "Anna Admin", Role::Admin).await;
        let accrue = |key: &str| kind_form(key, KindCategory::OvertimeAccrue);
        let first = create_time_kind(&e, &admin, accrue("accrue-a"))
            .await
            .unwrap();
        assert_eq!(
            create_time_kind(&e, &admin, accrue("accrue-b")).await,
            Err(StaffError::Conflict("one_accrue"))
        );
        // Deactivating the first makes room for another; the first cannot come back next to it,
        // and a take kind cannot become a second accrual kind either.
        set_time_kind_active(&e, &admin, first.id, false)
            .await
            .unwrap();
        let second = create_time_kind(&e, &admin, accrue("accrue-b"))
            .await
            .unwrap();
        assert_eq!(
            set_time_kind_active(&e, &admin, first.id, true).await,
            Err(StaffError::Conflict("one_accrue"))
        );
        let take = create_time_kind(&e, &admin, kind_form("take", KindCategory::OvertimeTake))
            .await
            .unwrap();
        assert_eq!(
            update_time_kind(&e, &admin, take.id, accrue("take")).await,
            Err(StaffError::Conflict("one_accrue"))
        );
        assert!(
            !set_time_kind_active(&e, &admin, second.id, false)
                .await
                .unwrap()
                .active
        );
        assert!(
            set_time_kind_active(&e, &admin, first.id, true)
                .await
                .unwrap()
                .active
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_kind_in_use_is_deactivated_not_recategorised(pool: PgPool) {
        let k = keys();
        let e = staff_env(&pool, &k);
        let admin = scope_with(&pool, &k, "Anna Admin", Role::Admin).await;
        let kind = create_time_kind(&e, &admin, kind_form("holiday", KindCategory::Absence))
            .await
            .unwrap();
        let day = NaiveDate::from_ymd_opt(2026, 12, 25).unwrap();
        let off = day_off::create(&pool, None, day, day, "Example day", admin.person_id)
            .await
            .unwrap();
        sqlx::query("UPDATE day_off SET time_kind_id = $2 WHERE id = $1")
            .bind(off.id)
            .bind(kind.id)
            .execute(&pool)
            .await
            .unwrap();

        assert!(list_time_kinds(&e).await.unwrap()[0].in_use);
        assert_eq!(
            update_time_kind(
                &e,
                &admin,
                kind.id,
                kind_form("holiday", KindCategory::PlannedExtra)
            )
            .await,
            Err(StaffError::Conflict("in_use"))
        );
        // Other fields still change, and the kind can be deactivated.
        let mut relabel = kind_form("holiday", KindCategory::Absence);
        relabel.label = "Public holiday".into();
        assert!(
            update_time_kind(&e, &admin, kind.id, relabel)
                .await
                .unwrap()
                .in_use
        );
        let off_kind = set_time_kind_active(&e, &admin, kind.id, false)
            .await
            .unwrap();
        assert!(!off_kind.active && off_kind.in_use);
        // Deleting is refused by the foreign key.
        assert!(
            sqlx::query("DELETE FROM time_kind WHERE id = $1")
                .bind(kind.id)
                .execute(&pool)
                .await
                .is_err()
        );
        let actions: Vec<String> = audit_rows(&pool).await.into_iter().map(|r| r.0).collect();
        assert_eq!(
            actions,
            [
                "time_kind.created",
                "time_kind.updated",
                "time_kind.deactivated"
            ]
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn activities_are_validated_changed_and_toggled_with_audit(pool: PgPool) {
        let k = keys();
        let e = staff_env(&pool, &k);
        let admin = scope_with(&pool, &k, "Anna Admin", Role::Admin).await;
        let made = create_activity(&e, &admin, activity_form("supervision"))
            .await
            .unwrap();
        assert_eq!(made.cost_centre.as_deref(), Some("4100"));
        let mut bad = activity_form("x");
        bad.cost_centre = Some("x".repeat(51));
        assert_eq!(
            create_activity(&e, &admin, bad).await,
            Err(StaffError::Invalid("cost_centre"))
        );
        let mut blank = activity_form("blank");
        blank.cost_centre = Some(" ".into());
        assert_eq!(
            create_activity(&e, &admin, blank)
                .await
                .unwrap()
                .cost_centre,
            None
        );

        let mut change = activity_form("supervision");
        change.colour = "#112233".into();
        change.cost_centre = None;
        let changed = update_activity(&e, &admin, made.id, change.clone())
            .await
            .unwrap();
        assert_eq!(
            (changed.colour.as_str(), changed.cost_centre.as_deref()),
            ("#112233", None)
        );
        let before = audit_rows(&pool).await.len();
        update_activity(&e, &admin, made.id, change.clone())
            .await
            .unwrap();
        assert_eq!(audit_rows(&pool).await.len(), before);
        assert_eq!(
            update_activity(&e, &admin, Uuid::new_v4(), change).await,
            Err(StaffError::NotFound)
        );
        assert!(
            !set_activity_active(&e, &admin, made.id, false)
                .await
                .unwrap()
                .active
        );
        assert_eq!(
            set_activity_active(&e, &admin, Uuid::new_v4(), true).await,
            Err(StaffError::NotFound)
        );
        let rows = audit_rows(&pool).await;
        assert_eq!(
            rows[2],
            (
                "activity.updated".into(),
                vec!["colour".into(), "cost_centre".into()]
            )
        );
        assert_eq!(rows.last().unwrap().0, "activity.deactivated");
        assert_eq!(list_activities(&e).await.unwrap().len(), 2);
    }
}
