//! The organisation file against the database: [`snapshot`] reads the current state as an
//! [`OrgConfig`], [`apply`] makes the database match a file. The database stays the live source;
//! a file is an import and an export.
//!
//! Matching (see `docs/operations.md`): sites and site groups on `key`, with a one-time fallback
//! on the name for a row that has no key yet (the key is stored on it); steering groups and
//! contract types on `code`, without regard to case; time kinds and activities on `key`. Nothing
//! is ever deleted. A section that is not in the file is not touched. People, roles, schedules
//! and agreements are not part of any file.

use std::collections::{HashMap, HashSet};

use crypto::DataKeys;
use orgconfig::{
    ActivityEntry, ContractTypeEntry, OrgConfig, Section, SiteEntry, SiteGroupEntry,
    SteeringGroupEntry, TimeKindEntry, ZonePolicy as FileZonePolicy, slug_key,
};
use sqlx::{Connection, PgConnection, PgPool};
use uuid::Uuid;

use super::activity::{self, ActivityInput};
use super::site::{self, SiteInput, ZonePolicy};
use super::steering_group::Updated;
use super::time_kind::{self, TimeKindInput};
use super::{RepoError, audit, contract_type, site_group, steering_group};

const SOURCE: &str = "source:toml";

/// Why an import failed. Nothing of the file ends up in the message but keys and codes.
#[derive(Debug, thiserror::Error)]
pub enum ApplyError {
    #[error(transparent)]
    Repo(#[from] RepoError),
    /// The file asks for something the database cannot take: a reference to a group that does not
    /// exist, a name that matches several sites, a category change of a kind in use.
    #[error("{0}")]
    Invalid(String),
}

impl From<sqlx::Error> for ApplyError {
    fn from(e: sqlx::Error) -> Self {
        Self::Repo(e.into())
    }
}

type Result<T> = std::result::Result<T, ApplyError>;

#[derive(Debug, Clone, Copy, Default)]
pub struct Options {
    /// Run everything, report, and write nothing.
    pub dry_run: bool,
    /// Deactivate the entries of a described section that the file does not list (not site
    /// groups: they have no active flag).
    pub deactivate_missing: bool,
}

/// One entry of a section, by its key or code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub section: Section,
    pub id: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Report {
    pub created: Vec<Item>,
    pub updated: Vec<Item>,
    pub unchanged: Vec<Item>,
    /// Deactivated because `deactivate_missing` was set.
    pub deactivated: Vec<Item>,
    /// In the database, not in the file, in a section the file describes. For a row without a key
    /// this is its name.
    pub not_in_file: Vec<Item>,
}

fn item(section: Section, id: &str) -> Item {
    Item {
        section,
        id: id.to_string(),
    }
}

/// Keys for rows that have none yet (a key made from the name, made unique), so an export can
/// always be imported back and then matches by name once.
fn assign_keys(rows: &[(Uuid, Option<String>, String)], fallback: &str) -> HashMap<Uuid, String> {
    let mut taken: HashSet<String> = rows.iter().filter_map(|(_, key, _)| key.clone()).collect();
    let mut keys = HashMap::new();
    for (id, key, name) in rows {
        let key = match key {
            Some(key) => key.clone(),
            None => {
                let base = slug_key(name).unwrap_or_else(|| fallback.to_string());
                let mut candidate = base.clone();
                let mut n = 2;
                while taken.contains(&candidate) {
                    let suffix = format!("-{n}");
                    let keep = domain::KEY_MAX_CHARS - suffix.len();
                    candidate = format!("{}{suffix}", &base[..base.len().min(keep)]);
                    n += 1;
                }
                taken.insert(candidate.clone());
                candidate
            }
        };
        keys.insert(*id, key);
    }
    keys
}

/// The same value as a shorter decimal: sites store the radius as f32.
fn radius(value: f64) -> f64 {
    (value as f32).to_string().parse().unwrap_or(value)
}

/// The current state, restricted to `sections`. Rows without a key get a derived one, so the
/// result always imports back.
pub async fn snapshot(
    pool: &PgPool,
    keys: &DataKeys,
    sections: &[Section],
) -> super::Result<OrgConfig> {
    let wants = |s: Section| sections.contains(&s);
    let mut config = OrgConfig::default();
    if wants(Section::SiteGroup) || wants(Section::Site) {
        let rows: Vec<(Uuid, Option<String>, String)> =
            sqlx::query_as("SELECT id, key, name FROM site_group ORDER BY lower(name), id")
                .fetch_all(pool)
                .await?;
        let group_keys = assign_keys(&rows, "group");
        if wants(Section::SiteGroup) {
            config.site_group = Some(
                site_group::list(pool)
                    .await?
                    .into_iter()
                    .map(|g| SiteGroupEntry {
                        key: group_keys[&g.id].clone(),
                        name: g.name,
                        cost_centre: g.cost_centre,
                    })
                    .collect(),
            );
        }
        if wants(Section::Site) {
            config.site = Some(site_entries(pool, keys, &group_keys).await?);
        }
    }
    if wants(Section::SteeringGroup) {
        config.steering_group = Some(
            steering_group::list(pool, false)
                .await?
                .into_iter()
                .map(|g| SteeringGroupEntry {
                    code: g.code,
                    name: g.name,
                    active: g.active,
                })
                .collect(),
        );
    }
    if wants(Section::ContractType) {
        config.contract_type = Some(
            contract_type::list(pool, false)
                .await?
                .into_iter()
                .map(|t| ContractTypeEntry {
                    code: t.code,
                    label: t.label,
                    clocks: t.clocks,
                    accrues_overtime: t.accrues_overtime,
                    active: t.active,
                })
                .collect(),
        );
    }
    if wants(Section::TimeKind) {
        config.time_kind = Some(
            time_kind::list(pool, false)
                .await?
                .into_iter()
                .map(|k| TimeKindEntry {
                    key: k.key,
                    label: k.label,
                    category: k.category,
                    colour: k.colour,
                    export_code: k.export_code,
                    pay: k.pay,
                    entered_by: k.entered_by,
                    exported: k.exported,
                    sort_order: Some(k.sort_order),
                    active: k.active,
                })
                .collect(),
        );
    }
    if wants(Section::Activity) {
        config.activity = Some(
            activity::list(pool, false)
                .await?
                .into_iter()
                .map(|a| ActivityEntry {
                    key: a.key,
                    label: a.label,
                    colour: a.colour,
                    cost_centre: a.cost_centre,
                    sort_order: Some(a.sort_order),
                    active: a.active,
                })
                .collect(),
        );
    }
    Ok(config)
}

async fn site_entries(
    pool: &PgPool,
    keys: &DataKeys,
    group_keys: &HashMap<Uuid, String>,
) -> super::Result<Vec<SiteEntry>> {
    let rows: Vec<(Uuid, Option<String>, String, Option<Uuid>)> =
        sqlx::query_as("SELECT id, key, name, group_id FROM site ORDER BY lower(name), id")
            .fetch_all(pool)
            .await?;
    let named: Vec<_> = rows
        .iter()
        .map(|(id, key, name, _)| (*id, key.clone(), name.clone()))
        .collect();
    let site_keys = assign_keys(&named, "site");
    let group_of: HashMap<Uuid, Uuid> = rows
        .iter()
        .filter_map(|(id, _, _, group)| group.map(|g| (*id, g)))
        .collect();
    Ok(site::list_sites(pool, keys, false)
        .await?
        .into_iter()
        .map(|s| SiteEntry {
            key: site_keys[&s.id].clone(),
            group: group_of.get(&s.id).map(|g| group_keys[g].clone()),
            name: s.name,
            address: s.address,
            lat: s.lat,
            lng: s.lng,
            radius_m: radius(s.radius_m),
            zone_policy: match s.zone_policy {
                ZonePolicy::Flag => FileZonePolicy::Flag,
                ZonePolicy::Block => FileZonePolicy::Block,
            },
            cost_centre: s.cost_centre,
            break_minutes: s.break_minutes,
            break_after_minutes: s.break_after_minutes,
            difference_margin_minutes: s.difference_margin_minutes,
            active: s.active,
        })
        .collect())
}

/// Collects the outcome and writes the audit rows of one run.
struct Run {
    actor: Option<Uuid>,
    deactivate_missing: bool,
    report: Report,
}

impl Run {
    async fn audit(
        &self,
        conn: &mut PgConnection,
        section: Section,
        action: &str,
        id: Uuid,
        fields: &[&str],
    ) -> Result<()> {
        let mut all = fields.to_vec();
        all.push(SOURCE);
        audit::record(
            conn,
            self.actor,
            &format!("{section}.{action}"),
            section.as_str(),
            Some(id),
            &all,
        )
        .await?;
        Ok(())
    }

    async fn created(
        &mut self,
        conn: &mut PgConnection,
        section: Section,
        name: &str,
        id: Uuid,
        fields: &[&str],
    ) -> Result<()> {
        self.audit(conn, section, "created", id, fields).await?;
        self.report.created.push(item(section, name));
        Ok(())
    }

    /// An entry that exists: unchanged when nothing differs, otherwise the caller has written.
    async fn existing(
        &mut self,
        conn: &mut PgConnection,
        section: Section,
        name: &str,
        id: Uuid,
        changed: &[&str],
    ) -> Result<()> {
        if changed.is_empty() {
            self.report.unchanged.push(item(section, name));
        } else {
            self.audit(conn, section, "updated", id, changed).await?;
            self.report.updated.push(item(section, name));
        }
        Ok(())
    }

    /// Lists what the file does not mention, and deactivates it when asked: `deactivate` runs the
    /// write for one id and says whether the row was active.
    async fn missing(
        &mut self,
        conn: &mut PgConnection,
        section: Section,
        rows: &[(Uuid, String, bool)],
        seen: &HashSet<Uuid>,
    ) -> Result<()> {
        for (id, name, active) in rows.iter().filter(|(id, ..)| !seen.contains(id)) {
            self.report.not_in_file.push(item(section, name));
            if self.deactivate_missing && *active && section != Section::SiteGroup {
                deactivate(conn, section, *id).await?;
                self.audit(conn, section, "deactivated", *id, &[]).await?;
                self.report.deactivated.push(item(section, name));
            }
        }
        Ok(())
    }
}

async fn deactivate(conn: &mut PgConnection, section: Section, id: Uuid) -> Result<()> {
    let sql = match section {
        Section::Site => "UPDATE site SET active = false WHERE id = $1",
        Section::SteeringGroup => "UPDATE steering_group SET active = false WHERE id = $1",
        Section::ContractType => "UPDATE contract_type SET active = false WHERE id = $1",
        Section::TimeKind => "UPDATE time_kind SET active = false WHERE id = $1",
        Section::Activity => "UPDATE activity SET active = false WHERE id = $1",
        Section::SiteGroup => return Ok(()),
    };
    sqlx::query(sql).bind(id).execute(conn).await?;
    Ok(())
}

fn changed(checks: &[(&'static str, bool)]) -> Vec<&'static str> {
    checks
        .iter()
        .filter_map(|(field, differs)| differs.then_some(*field))
        .collect()
}

/// Makes the database match the sections the file describes, in one transaction (a savepoint when
/// `conn` is inside one). With `dry_run` everything runs and is rolled back, so a conflict shows
/// up in the dry run too. Writes an audit row per change with the field `source:toml`, and one
/// `org_config.imported` row for the run.
///
/// On an error the caller must discard the connection's transaction (a failed statement aborts it).
pub async fn apply(
    conn: &mut PgConnection,
    keys: &DataKeys,
    config: &OrgConfig,
    actor: Option<Uuid>,
    options: Options,
) -> Result<Report> {
    let mut tx = conn.begin().await?;
    let mut run = Run {
        actor,
        deactivate_missing: options.deactivate_missing,
        report: Report::default(),
    };
    if let Some(entries) = &config.site_group {
        apply_site_groups(&mut tx, &mut run, entries).await?;
    }
    if let Some(entries) = &config.site {
        apply_sites(&mut tx, keys, &mut run, entries).await?;
    }
    if let Some(entries) = &config.steering_group {
        apply_steering_groups(&mut tx, &mut run, entries).await?;
    }
    if let Some(entries) = &config.contract_type {
        apply_contract_types(&mut tx, &mut run, entries).await?;
    }
    if let Some(entries) = &config.time_kind {
        apply_time_kinds(&mut tx, &mut run, entries).await?;
    }
    if let Some(entries) = &config.activity {
        apply_activities(&mut tx, &mut run, entries).await?;
    }
    let sections: Vec<&str> = config.sections().into_iter().map(Section::as_str).collect();
    let mut fields = vec![SOURCE];
    fields.extend(sections);
    audit::record(
        &mut *tx,
        actor,
        "org_config.imported",
        "org_config",
        None,
        &fields,
    )
    .await?;
    if options.dry_run {
        tx.rollback().await?;
    } else {
        tx.commit().await?;
    }
    Ok(run.report)
}

type KeyedRow = (Uuid, Option<String>, String);

/// The row with this key, else the only key-less row that `same_name` accepts (one-time fallback,
/// which then gets the key). Two candidates are ambiguous.
fn find_keyed<'a>(
    rows: &'a [KeyedRow],
    used: &HashSet<Uuid>,
    section: Section,
    key: &str,
    same_name: impl Fn(&str) -> bool,
) -> Result<Option<&'a KeyedRow>> {
    if let Some(row) = rows.iter().find(|(_, k, _)| k.as_deref() == Some(key)) {
        return Ok(Some(row));
    }
    let mut candidates = rows
        .iter()
        .filter(|(id, k, name)| k.is_none() && !used.contains(id) && same_name(name));
    let first = candidates.next();
    if candidates.next().is_some() {
        return Err(ApplyError::Invalid(format!(
            "{section} {key}: its name matches several rows without a key; give them keys first"
        )));
    }
    Ok(first)
}

async fn set_group_key(conn: &mut PgConnection, id: Uuid, key: &str) -> Result<()> {
    sqlx::query("UPDATE site_group SET key = $2 WHERE id = $1")
        .bind(id)
        .bind(key)
        .execute(conn)
        .await?;
    Ok(())
}

async fn apply_site_groups(
    conn: &mut PgConnection,
    run: &mut Run,
    entries: &[SiteGroupEntry],
) -> Result<()> {
    let section = Section::SiteGroup;
    let rows: Vec<KeyedRow> = sqlx::query_as("SELECT id, key, name FROM site_group")
        .fetch_all(&mut *conn)
        .await?;
    let mut seen = HashSet::new();
    for e in entries {
        let found = find_keyed(&rows, &seen, section, &e.key, |n| {
            n.to_lowercase() == e.name.to_lowercase()
        })?;
        let Some((id, key, _)) = found else {
            let made = site_group::create(&mut *conn, &e.name, e.cost_centre.as_deref()).await?;
            set_group_key(conn, made.id, &e.key).await?;
            seen.insert(made.id);
            run.created(
                conn,
                section,
                &e.key,
                made.id,
                &["key", "name", "cost_centre"],
            )
            .await?;
            continue;
        };
        seen.insert(*id);
        let current = site_group::get(&mut *conn, *id)
            .await?
            .ok_or(RepoError::NotFound)?;
        let fields = changed(&[
            ("key", key.as_deref() != Some(e.key.as_str())),
            ("name", current.name != e.name),
            ("cost_centre", current.cost_centre != e.cost_centre),
        ]);
        if fields.contains(&"name") || fields.contains(&"cost_centre") {
            site_group::update(&mut *conn, *id, &e.name, e.cost_centre.as_deref()).await?;
        }
        if fields.contains(&"key") {
            set_group_key(conn, *id, &e.key).await?;
        }
        run.existing(conn, section, &e.key, *id, &fields).await?;
    }
    let missing: Vec<_> = rows
        .iter()
        .map(|(id, key, name)| (*id, key.clone().unwrap_or_else(|| name.clone()), true))
        .collect();
    run.missing(conn, section, &missing, &seen).await
}

#[derive(sqlx::FromRow)]
struct SiteRef {
    id: Uuid,
    key: Option<String>,
    name: String,
    group_id: Option<Uuid>,
    active: bool,
}

async fn apply_sites(
    conn: &mut PgConnection,
    keys: &DataKeys,
    run: &mut Run,
    entries: &[SiteEntry],
) -> Result<()> {
    let section = Section::Site;
    let rows: Vec<SiteRef> = sqlx::query_as("SELECT id, key, name, group_id, active FROM site")
        .fetch_all(&mut *conn)
        .await?;
    let keyed: Vec<KeyedRow> = rows
        .iter()
        .map(|r| (r.id, r.key.clone(), r.name.clone()))
        .collect();
    let group_ids: HashMap<String, Uuid> =
        sqlx::query_as::<_, (String, Uuid)>("SELECT key, id FROM site_group WHERE key IS NOT NULL")
            .fetch_all(&mut *conn)
            .await?
            .into_iter()
            .collect();
    let mut seen = HashSet::new();
    for e in entries {
        let group_id = match &e.group {
            None => None,
            Some(g) => Some(*group_ids.get(g).ok_or_else(|| {
                ApplyError::Invalid(format!("site {}: unknown site group {g}", e.key))
            })?),
        };
        let input = SiteInput {
            name: e.name.clone(),
            address: e.address.clone(),
            lat: e.lat,
            lng: e.lng,
            radius_m: e.radius_m,
            break_minutes: e.break_minutes,
            break_after_minutes: e.break_after_minutes,
            zone_policy: match e.zone_policy {
                FileZonePolicy::Flag => ZonePolicy::Flag,
                FileZonePolicy::Block => ZonePolicy::Block,
            },
            active: e.active,
        };
        let found = find_keyed(&keyed, &seen, section, &e.key, |n| n == e.name)?;
        let Some((id, key, _)) = found else {
            let made = site::create_site(&mut *conn, keys, &input).await?;
            set_site_extras(conn, made.id, &e.key, group_id, e).await?;
            seen.insert(made.id);
            run.created(conn, section, &e.key, made.id, &SITE_FIELDS)
                .await?;
            continue;
        };
        seen.insert(*id);
        let current = site::get_site(&mut *conn, keys, *id)
            .await?
            .ok_or(RepoError::NotFound)?;
        let current_group = rows.iter().find(|r| r.id == *id).and_then(|r| r.group_id);
        let fields = changed(&[
            ("key", key.as_deref() != Some(e.key.as_str())),
            ("name", current.name != input.name),
            ("address", current.address != input.address),
            ("lat", current.lat != input.lat),
            ("lng", current.lng != input.lng),
            // The radius is stored as f32.
            ("radius_m", current.radius_m as f32 != input.radius_m as f32),
            (
                "break_minutes",
                current.break_minutes != input.break_minutes,
            ),
            (
                "break_after_minutes",
                current.break_after_minutes != input.break_after_minutes,
            ),
            ("zone_policy", current.zone_policy != input.zone_policy),
            ("active", current.active != input.active),
            ("group", current_group != group_id),
            ("cost_centre", current.cost_centre != e.cost_centre),
            (
                "difference_margin_minutes",
                current.difference_margin_minutes != e.difference_margin_minutes,
            ),
        ]);
        if !fields.is_empty() {
            site::update_site(&mut *conn, keys, *id, &input).await?;
            set_site_extras(conn, *id, &e.key, group_id, e).await?;
        }
        run.existing(conn, section, &e.key, *id, &fields).await?;
    }
    let missing: Vec<_> = rows
        .iter()
        .map(|r| {
            (
                r.id,
                r.key.clone().unwrap_or_else(|| r.name.clone()),
                r.active,
            )
        })
        .collect();
    run.missing(conn, section, &missing, &seen).await
}

const SITE_FIELDS: [&str; 13] = [
    "key",
    "name",
    "address",
    "lat",
    "lng",
    "radius_m",
    "break_minutes",
    "break_after_minutes",
    "zone_policy",
    "active",
    "group",
    "cost_centre",
    "difference_margin_minutes",
];

/// The fields of a site that have no place in `SiteInput`.
async fn set_site_extras(
    conn: &mut PgConnection,
    id: Uuid,
    key: &str,
    group_id: Option<Uuid>,
    e: &SiteEntry,
) -> Result<()> {
    sqlx::query(
        "UPDATE site SET key = $2, group_id = $3, cost_centre = $4, \
         difference_margin_minutes = $5 WHERE id = $1",
    )
    .bind(id)
    .bind(key)
    .bind(group_id)
    .bind(&e.cost_centre)
    .bind(e.difference_margin_minutes)
    .execute(conn)
    .await?;
    Ok(())
}

async fn apply_steering_groups(
    conn: &mut PgConnection,
    run: &mut Run,
    entries: &[SteeringGroupEntry],
) -> Result<()> {
    let section = Section::SteeringGroup;
    let rows = steering_group::list(&mut *conn, false).await?;
    let mut seen = HashSet::new();
    for e in entries {
        let found = rows
            .iter()
            .find(|g| g.code.to_lowercase() == e.code.to_lowercase());
        let Some(current) = found else {
            let made = steering_group::create(&mut *conn, &e.code, &e.name).await?;
            if !e.active {
                steering_group::set_active(&mut *conn, made.id, false).await?;
            }
            seen.insert(made.id);
            run.created(conn, section, &e.code, made.id, &["code", "name", "active"])
                .await?;
            continue;
        };
        seen.insert(current.id);
        let fields = changed(&[
            ("name", current.name != e.name),
            ("active", current.active != e.active),
        ]);
        if fields.contains(&"name") {
            // The code stays as stored, so a link never blocks the update.
            match steering_group::update(&mut *conn, current.id, &current.code, &e.name).await? {
                Updated::Saved(_) => {}
                Updated::CodeInUse => {
                    return Err(ApplyError::Invalid(format!(
                        "steering_group {}: cannot be updated",
                        e.code
                    )));
                }
            }
        }
        if fields.contains(&"active") {
            steering_group::set_active(&mut *conn, current.id, e.active).await?;
        }
        run.existing(conn, section, &e.code, current.id, &fields)
            .await?;
    }
    let missing: Vec<_> = rows
        .iter()
        .map(|g| (g.id, g.code.clone(), g.active))
        .collect();
    run.missing(conn, section, &missing, &seen).await
}

async fn apply_contract_types(
    conn: &mut PgConnection,
    run: &mut Run,
    entries: &[ContractTypeEntry],
) -> Result<()> {
    let section = Section::ContractType;
    let rows = contract_type::list(&mut *conn, false).await?;
    let mut seen = HashSet::new();
    for e in entries {
        let found = rows
            .iter()
            .find(|t| t.code.to_lowercase() == e.code.to_lowercase());
        let Some(current) = found else {
            let made =
                contract_type::create(&mut *conn, &e.code, &e.label, e.clocks, e.accrues_overtime)
                    .await?;
            if !e.active {
                contract_type::set_active(&mut *conn, made.id, false).await?;
            }
            seen.insert(made.id);
            run.created(
                conn,
                section,
                &e.code,
                made.id,
                &["code", "label", "clocks", "accrues_overtime", "active"],
            )
            .await?;
            continue;
        };
        seen.insert(current.id);
        let fields = changed(&[
            ("label", current.label != e.label),
            ("clocks", current.clocks != e.clocks),
            (
                "accrues_overtime",
                current.accrues_overtime != e.accrues_overtime,
            ),
            ("active", current.active != e.active),
        ]);
        if fields.iter().any(|f| *f != "active") {
            contract_type::update(
                &mut *conn,
                current.id,
                &current.code,
                &e.label,
                e.clocks,
                e.accrues_overtime,
            )
            .await?;
        }
        if fields.contains(&"active") {
            contract_type::set_active(&mut *conn, current.id, e.active).await?;
        }
        run.existing(conn, section, &e.code, current.id, &fields)
            .await?;
    }
    let missing: Vec<_> = rows
        .iter()
        .map(|t| (t.id, t.code.clone(), t.active))
        .collect();
    run.missing(conn, section, &missing, &seen).await
}

async fn apply_time_kinds(
    conn: &mut PgConnection,
    run: &mut Run,
    entries: &[TimeKindEntry],
) -> Result<()> {
    let section = Section::TimeKind;
    let rows = time_kind::list(&mut *conn, false).await?;
    let in_use = time_kind::used_ids(&mut *conn).await?;
    let mut seen = HashSet::new();
    // Deactivations first, so moving the one active accrual kind to another entry does not clash.
    let ordered = entries
        .iter()
        .filter(|e| !e.active)
        .chain(entries.iter().filter(|e| e.active));
    for e in ordered {
        let found = rows.iter().find(|k| k.key == e.key);
        let input = TimeKindInput {
            label: e.label.clone(),
            colour: e.colour.clone(),
            category: e.category,
            export_code: e.export_code.clone(),
            pay: e.pay,
            entered_by: e.entered_by,
            exported: e.exported,
            sort_order: e.sort_order.or(found.map(|k| k.sort_order)).unwrap_or(0),
        };
        let Some(current) = found else {
            let made = time_kind::create(&mut *conn, &e.key, &input).await?;
            if !e.active {
                time_kind::set_active(&mut *conn, made.id, false).await?;
            }
            seen.insert(made.id);
            run.created(
                conn,
                section,
                &e.key,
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
                    "active",
                ],
            )
            .await?;
            continue;
        };
        seen.insert(current.id);
        let fields = changed(&[
            ("label", current.label != input.label),
            ("colour", current.colour != input.colour),
            ("category", current.category != input.category),
            ("export_code", current.export_code != input.export_code),
            ("pay", current.pay != input.pay),
            ("entered_by", current.entered_by != input.entered_by),
            ("exported", current.exported != input.exported),
            ("sort_order", current.sort_order != input.sort_order),
            ("active", current.active != e.active),
        ]);
        if fields.contains(&"category") && in_use.contains(&current.id) {
            return Err(ApplyError::Invalid(format!(
                "time_kind {}: the category of a kind in use cannot change",
                e.key
            )));
        }
        if fields.iter().any(|f| *f != "active") {
            time_kind::update(&mut *conn, current.id, &input).await?;
        }
        if fields.contains(&"active") {
            time_kind::set_active(&mut *conn, current.id, e.active).await?;
        }
        run.existing(conn, section, &e.key, current.id, &fields)
            .await?;
    }
    let missing: Vec<_> = rows
        .iter()
        .map(|k| (k.id, k.key.clone(), k.active))
        .collect();
    run.missing(conn, section, &missing, &seen).await
}

async fn apply_activities(
    conn: &mut PgConnection,
    run: &mut Run,
    entries: &[ActivityEntry],
) -> Result<()> {
    let section = Section::Activity;
    let rows = activity::list(&mut *conn, false).await?;
    let mut seen = HashSet::new();
    for e in entries {
        let found = rows.iter().find(|a| a.key == e.key);
        let input = ActivityInput {
            label: e.label.clone(),
            colour: e.colour.clone(),
            cost_centre: e.cost_centre.clone(),
            sort_order: e.sort_order.or(found.map(|a| a.sort_order)).unwrap_or(0),
        };
        let Some(current) = found else {
            let made = activity::create(&mut *conn, &e.key, &input).await?;
            if !e.active {
                activity::set_active(&mut *conn, made.id, false).await?;
            }
            seen.insert(made.id);
            run.created(
                conn,
                section,
                &e.key,
                made.id,
                &[
                    "key",
                    "label",
                    "colour",
                    "cost_centre",
                    "sort_order",
                    "active",
                ],
            )
            .await?;
            continue;
        };
        seen.insert(current.id);
        let fields = changed(&[
            ("label", current.label != input.label),
            ("colour", current.colour != input.colour),
            ("cost_centre", current.cost_centre != input.cost_centre),
            ("sort_order", current.sort_order != input.sort_order),
            ("active", current.active != e.active),
        ]);
        if fields.iter().any(|f| *f != "active") {
            activity::update(&mut *conn, current.id, &input).await?;
        }
        if fields.contains(&"active") {
            activity::set_active(&mut *conn, current.id, e.active).await?;
        }
        run.existing(conn, section, &e.key, current.id, &fields)
            .await?;
    }
    let missing: Vec<_> = rows
        .iter()
        .map(|a| (a.id, a.key.clone(), a.active))
        .collect();
    run.missing(conn, section, &missing, &seen).await
}

#[cfg(test)]
mod tests {
    use crypto::generate_key_line;

    use super::*;

    const EXAMPLE: &str = include_str!("../../../../config/example/organisation.toml");
    const TABLES: [&str; 6] = [
        "site_group",
        "site",
        "steering_group",
        "contract_type",
        "time_kind",
        "activity",
    ];

    /// One key for the whole test run: a run after another one reads what the first one encrypted.
    fn keys() -> DataKeys {
        static LINE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
        DataKeys::parse(LINE.get_or_init(|| generate_key_line(1))).unwrap()
    }

    fn example() -> OrgConfig {
        orgconfig::parse(EXAMPLE).unwrap()
    }

    async fn run(pool: &PgPool, config: &OrgConfig, options: Options) -> Report {
        let mut conn = pool.acquire().await.unwrap();
        apply(&mut conn, &keys(), config, None, options)
            .await
            .unwrap()
    }

    async fn count(pool: &PgPool, table: &str) -> i64 {
        // Test only: the table names come from `TABLES` and `audit_log`.
        sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT count(*) FROM {table}")))
            .fetch_one(pool)
            .await
            .unwrap()
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn second_run_changes_nothing(pool: PgPool) {
        let first = run(&pool, &example(), Options::default()).await;
        assert_eq!(first.created.len(), 9);
        assert!(first.updated.is_empty() && first.unchanged.is_empty());

        let audit_rows = count(&pool, "audit_log").await;
        let second = run(&pool, &example(), Options::default()).await;
        assert!(second.created.is_empty() && second.updated.is_empty());
        assert_eq!(second.unchanged.len(), 9);
        assert!(second.not_in_file.is_empty());
        // Only the summary row of the second run is new.
        assert_eq!(count(&pool, "audit_log").await, audit_rows + 1);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn dry_run_writes_nothing_but_reports_the_same(pool: PgPool) {
        let dry = run(
            &pool,
            &example(),
            Options {
                dry_run: true,
                ..Options::default()
            },
        )
        .await;
        assert_eq!(dry.created.len(), 9);
        for table in TABLES.into_iter().chain(["audit_log"]) {
            assert_eq!(count(&pool, table).await, 0, "{table}");
        }
        let real = run(&pool, &example(), Options::default()).await;
        assert_eq!(real, dry);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_site_without_a_key_is_matched_by_name_once(pool: PgPool) {
        let k = keys();
        let existing = SiteInput {
            name: "Voorbeeldschool Noord".into(),
            address: None,
            lat: None,
            lng: None,
            radius_m: 50.0,
            break_minutes: 30,
            break_after_minutes: 360,
            zone_policy: ZonePolicy::Flag,
            active: true,
        };
        let made = site::create_site(&pool, &k, &existing).await.unwrap();
        let config = example();

        let first = run(&pool, &config, Options::default()).await;
        assert!(first.updated.contains(&item(Section::Site, "school-noord")));
        assert_eq!(count(&pool, "site").await, 2);
        let stored: Option<String> = sqlx::query_scalar("SELECT key FROM site WHERE id = $1")
            .bind(made.id)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(stored.as_deref(), Some("school-noord"));

        // Renamed in the file: the key matches now, the name no longer matters.
        let mut renamed = config.clone();
        renamed.site.as_mut().unwrap()[0].name = "Voorbeeldschool Noord 2".into();
        let second = run(&pool, &renamed, Options::default()).await;
        assert!(
            second
                .updated
                .contains(&item(Section::Site, "school-noord"))
        );
        assert_eq!(count(&pool, "site").await, 2);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn entries_missing_from_the_file_are_listed_and_kept(pool: PgPool) {
        run(&pool, &example(), Options::default()).await;
        let mut smaller = example();
        smaller.steering_group = Some(Vec::new());
        smaller.activity = None;
        let report = run(&pool, &smaller, Options::default()).await;
        assert_eq!(report.not_in_file, [item(Section::SteeringGroup, "SG-01")]);
        assert!(report.deactivated.is_empty());
        // Nothing was deleted, and the absent activity section was left alone.
        assert_eq!(count(&pool, "steering_group").await, 1);
        assert_eq!(count(&pool, "activity").await, 1);
        let active: bool = sqlx::query_scalar("SELECT active FROM steering_group")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert!(active);

        let report = run(
            &pool,
            &smaller,
            Options {
                deactivate_missing: true,
                ..Options::default()
            },
        )
        .await;
        assert_eq!(report.deactivated, [item(Section::SteeringGroup, "SG-01")]);
        let active: bool = sqlx::query_scalar("SELECT active FROM steering_group")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert!(!active);
        assert_eq!(count(&pool, "steering_group").await, 1);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn codes_match_without_regard_to_case(pool: PgPool) {
        run(&pool, &example(), Options::default()).await;
        let mut again = example();
        again.steering_group.as_mut().unwrap()[0].code = "sg-01".into();
        again.contract_type.as_mut().unwrap()[0].code = "stud".into();
        let report = run(&pool, &again, Options::default()).await;
        assert!(report.created.is_empty() && report.updated.is_empty());
        assert_eq!(count(&pool, "steering_group").await, 1);
        assert_eq!(count(&pool, "contract_type").await, 1);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn changes_are_audited_with_their_source(pool: PgPool) {
        run(&pool, &example(), Options::default()).await;
        let mut changed = example();
        changed.activity.as_mut().unwrap()[0].label = "Opvang".into();
        run(&pool, &changed, Options::default()).await;
        let fields: Vec<String> = sqlx::query_scalar(
            "SELECT unnest(changed_fields) FROM audit_log WHERE action = 'activity.updated'",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(fields, ["label", SOURCE]);
        let summaries: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM audit_log WHERE action = 'org_config.imported'",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(summaries, 2);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn an_unknown_group_is_refused(pool: PgPool) {
        let config = OrgConfig {
            site: example().site,
            ..OrgConfig::default()
        };
        let mut conn = pool.acquire().await.unwrap();
        let err = apply(&mut conn, &keys(), &config, None, Options::default())
            .await
            .unwrap_err();
        assert!(matches!(err, ApplyError::Invalid(_)), "{err}");
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn an_export_imports_back_unchanged(pool: PgPool) {
        run(&pool, &example(), Options::default()).await;
        let exported = snapshot(&pool, &keys(), &Section::ALL).await.unwrap();
        let text = orgconfig::to_toml(&exported).unwrap();
        let again = orgconfig::parse(&text).unwrap();
        let report = run(&pool, &again, Options::default()).await;
        assert!(report.created.is_empty() && report.updated.is_empty());
        assert_eq!(report.unchanged.len(), 9);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_keyless_site_is_exported_with_a_derived_key(pool: PgPool) {
        let k = keys();
        let input = SiteInput {
            name: "Voorbeeldschool Oost".into(),
            address: None,
            lat: None,
            lng: None,
            radius_m: 50.0,
            break_minutes: 30,
            break_after_minutes: 360,
            zone_policy: ZonePolicy::Flag,
            active: true,
        };
        site::create_site(&pool, &k, &input).await.unwrap();
        let exported = snapshot(&pool, &k, &[Section::Site]).await.unwrap();
        assert_eq!(
            exported.site.as_ref().unwrap()[0].key,
            "voorbeeldschool-oost"
        );
        assert!(exported.site_group.is_none());
        let report = run(&pool, &exported, Options::default()).await;
        assert_eq!(
            report.updated,
            [item(Section::Site, "voorbeeldschool-oost")]
        );
    }
}
