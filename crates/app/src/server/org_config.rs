//! Import and export of the organisation file by admins. The file format and the matching rules
//! live in the `orgconfig` crate and `store::repo::org_config`; this adds the size limit, the
//! admin check and the DTOs. Imports never delete, and never deactivate (the CLI has the flag).

use orgconfig::Section;
use store::repo::RepoError;
use store::repo::org_config::{self, ApplyError, Item, Options, Report};
use store::repo::role::StaffScope;

use super::staff::{Result, StaffEnv, StaffError, require_admin};
use crate::api::org_config::{
    OrgConfigImportDto, OrgConfigItemDto, OrgConfigProblemDto, OrgConfigReportDto,
};

/// Largest file an import accepts, in bytes.
pub const MAX_FILE_BYTES: usize = 256 * 1024;

fn items(items: Vec<Item>) -> Vec<OrgConfigItemDto> {
    items
        .into_iter()
        .map(|i| OrgConfigItemDto {
            section: i.section.to_string(),
            id: i.id,
        })
        .collect()
}

fn report_dto(report: Report) -> OrgConfigReportDto {
    OrgConfigReportDto {
        created: items(report.created),
        updated: items(report.updated),
        unchanged: items(report.unchanged),
        not_in_file: items(report.not_in_file),
    }
}

fn problems(dry_run: bool, problems: Vec<(String, String)>) -> OrgConfigImportDto {
    OrgConfigImportDto {
        dry_run,
        problems: problems
            .into_iter()
            .map(|(path, message)| OrgConfigProblemDto { path, message })
            .collect(),
        report: None,
    }
}

/// Admins only. A file over [`MAX_FILE_BYTES`] is `Invalid("toml")`. Problems in the file, and
/// references the database cannot resolve, are answered as problems; with `dry_run` nothing is
/// written.
pub async fn import(
    env: &StaffEnv<'_>,
    scope: &StaffScope,
    text: &str,
    dry_run: bool,
) -> Result<OrgConfigImportDto> {
    require_admin(scope)?;
    if text.len() > MAX_FILE_BYTES {
        return Err(StaffError::Invalid("toml"));
    }
    let config = match orgconfig::parse(text) {
        Ok(config) => config,
        Err(found) => {
            let found = found.into_iter().map(|p| (p.path, p.message)).collect();
            return Ok(problems(dry_run, found));
        }
    };
    let mut conn = env.pool.acquire().await.map_err(RepoError::from)?;
    let options = Options {
        dry_run,
        deactivate_missing: false,
    };
    match org_config::apply(&mut conn, env.keys, &config, Some(scope.person_id), options).await {
        Ok(report) => Ok(OrgConfigImportDto {
            dry_run,
            problems: Vec::new(),
            report: Some(report_dto(report)),
        }),
        Err(ApplyError::Invalid(message)) => Ok(problems(dry_run, vec![(String::new(), message)])),
        Err(ApplyError::Repo(RepoError::Taken(what))) => Err(StaffError::Conflict(what)),
        Err(ApplyError::Repo(e)) => Err(e.into()),
    }
}

/// Admins only. The current state as a file; `sections` empty means every section.
pub async fn export(env: &StaffEnv<'_>, scope: &StaffScope, sections: &[String]) -> Result<String> {
    require_admin(scope)?;
    let sections = if sections.is_empty() {
        Section::ALL.to_vec()
    } else {
        sections
            .iter()
            .map(|s| s.parse::<Section>())
            .collect::<std::result::Result<_, _>>()
            .map_err(|_| StaffError::Invalid("section"))?
    };
    let config = org_config::snapshot(env.pool, env.keys, &sections).await?;
    orgconfig::to_toml(&config).map_err(|e| {
        tracing::error!(error = %e, "organisation file could not be written");
        StaffError::Internal
    })
}

#[cfg(test)]
mod tests {
    use crypto::{BlindIndexKey, DataKeys, generate_key_line};
    use sqlx::PgPool;
    use store::repo::person;
    use store::repo::role::{self, Role};

    use super::*;

    const EXAMPLE: &str = include_str!("../../../../config/example/organisation.toml");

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

    async fn scope_with(pool: &PgPool, k: &Keys, role: Role) -> StaffScope {
        let id = person::create_person(pool, &k.0, &k.1, "Test Persoon", None)
            .await
            .unwrap()
            .id;
        role::assign(pool, id, role, None, None).await.unwrap();
        role::scope_from_roles(id, &role::roles_of(pool, id).await.unwrap()).unwrap()
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn only_admins_import_and_export(pool: PgPool) {
        let k = keys();
        let env = staff_env(&pool, &k);
        let hr = scope_with(&pool, &k, Role::Hr).await;
        assert_eq!(
            import(&env, &hr, EXAMPLE, false).await,
            Err(StaffError::Forbidden)
        );
        assert_eq!(export(&env, &hr, &[]).await, Err(StaffError::Forbidden));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn dry_run_then_apply_then_export(pool: PgPool) {
        let k = keys();
        let env = staff_env(&pool, &k);
        let admin = scope_with(&pool, &k, Role::Admin).await;

        let dry = import(&env, &admin, EXAMPLE, true).await.unwrap();
        assert!(dry.problems.is_empty());
        assert_eq!(dry.report.unwrap().created.len(), 9);
        assert_eq!(
            export(&env, &admin, &["activity".into()]).await.unwrap(),
            "format_version = 1\nactivity = []\n"
        );

        let real = import(&env, &admin, EXAMPLE, false).await.unwrap();
        assert_eq!(real.report.unwrap().created.len(), 9);
        let text = export(&env, &admin, &["activity".into()]).await.unwrap();
        assert!(text.contains("key = \"supervision\""));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn problems_and_oversized_files_write_nothing(pool: PgPool) {
        let k = keys();
        let env = staff_env(&pool, &k);
        let admin = scope_with(&pool, &k, Role::Admin).await;
        let bad = import(&env, &admin, "[[site]]\nkey = \"A B\"", false)
            .await
            .unwrap();
        assert!(!bad.problems.is_empty() && bad.report.is_none());
        let huge = "#".repeat(MAX_FILE_BYTES + 1);
        assert_eq!(
            import(&env, &admin, &huge, false).await,
            Err(StaffError::Invalid("toml"))
        );
        assert_eq!(
            export(&env, &admin, &["nope".into()]).await,
            Err(StaffError::Invalid("section"))
        );
    }
}
