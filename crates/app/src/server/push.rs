//! The Web Push channel: the sender (any notice to any person's subscriptions) and the
//! subscription logic behind the `api::push` server functions. The channel is generic: a
//! notification kind builds a [`Notice`] and calls [`Sender::send`]; the first is "forgot to stop"
//! (`forgot_stop`).
//!
//! Subscriptions are personal data (encrypted in the repository); nothing here logs an endpoint or
//! a key, only subscription ids. Sending never runs in a request: the scheduler does it.

use std::sync::Arc;

use crypto::DataKeys;
use push::{Notice, Outcome, Target, Transport, WebPush, validate_subscription};
use sqlx::PgPool;
use store::repo::push as repo;
use tokio::sync::Semaphore;
use uuid::Uuid;

use super::config::AppConfig;
use super::staff::{Result, StaffEnv, StaffError};
use crate::api::push::PushConfigDto;

/// How many deliveries run at the same time.
const CONCURRENT_DELIVERIES: usize = 8;

/// The configured channel: what the browser needs and the sender. Present in the application
/// state only when Web Push is configured.
pub struct PushService {
    pub public_key: String,
    pub sender: Sender<WebPush>,
}

impl PushService {
    /// `None` when `VAPID_KEY_FILE` and `VAPID_SUBJECT` are not set.
    pub fn from_config(
        config: &AppConfig,
        pool: &PgPool,
        keys: &Arc<DataKeys>,
    ) -> anyhow::Result<Option<Self>> {
        let Some(vapid) = &config.vapid else {
            return Ok(None);
        };
        let key = push::VapidKey::from_file(&vapid.key_file).map_err(|e| {
            anyhow::anyhow!(
                "cannot load VAPID key from VAPID_KEY_FILE ({}): {e}",
                vapid.key_file.display()
            )
        })?;
        let public_key = key.public_key();
        let transport = WebPush::new(key, vapid.subject.clone())?;
        Ok(Some(Self {
            public_key,
            sender: Sender::new(pool.clone(), keys.clone(), Arc::new(transport)),
        }))
    }

    pub fn config(&self) -> PushConfigDto {
        PushConfigDto {
            available: true,
            public_key: Some(self.public_key.clone()),
        }
    }
}

/// What the browser needs to subscribe: nothing when the channel is off.
pub fn config_of(service: Option<&PushService>) -> PushConfigDto {
    service.map_or(
        PushConfigDto {
            available: false,
            public_key: None,
        },
        PushService::config,
    )
}

/// Sends notices over a [`Transport`]. Cheap to clone: tasks get their own copy.
pub struct Sender<T> {
    pool: PgPool,
    keys: Arc<DataKeys>,
    transport: Arc<T>,
    permits: Arc<Semaphore>,
}

impl<T> Clone for Sender<T> {
    fn clone(&self) -> Self {
        Self {
            pool: self.pool.clone(),
            keys: self.keys.clone(),
            transport: self.transport.clone(),
            permits: self.permits.clone(),
        }
    }
}

impl<T: Transport> Sender<T> {
    pub fn new(pool: PgPool, keys: Arc<DataKeys>, transport: Arc<T>) -> Self {
        Self {
            pool,
            keys,
            transport,
            permits: Arc::new(Semaphore::new(CONCURRENT_DELIVERIES)),
        }
    }

    /// Sends `notice` to every subscription of `person_id` and settles each one by what the push
    /// service answered: delivered (failures reset), gone (404/410: the subscription is deleted)
    /// or failed (counted; removed after repeated failures). Returns the outcome per
    /// subscription id. A person without subscriptions gets nothing.
    pub async fn send(&self, person_id: Uuid, notice: &Notice) -> Result<Vec<(Uuid, Outcome)>> {
        let subscriptions = repo::of_person(&self.pool, &self.keys, person_id).await?;
        let payload = notice.to_bytes();
        let mut outcomes = Vec::with_capacity(subscriptions.len());
        for subscription in subscriptions {
            let target = Target {
                endpoint: subscription.endpoint,
                p256dh: subscription.keys.p256dh,
                auth: subscription.keys.auth,
            };
            let outcome = {
                // Only closed when the semaphore is dropped, which never happens while sending.
                let _permit = self.permits.acquire().await.ok();
                self.transport.deliver(&target, &payload).await
            };
            match outcome {
                Outcome::Delivered => repo::record_success(&self.pool, subscription.id).await?,
                Outcome::Gone => repo::delete(&self.pool, subscription.id).await?,
                Outcome::Failed => {
                    let removed = repo::record_failure(&self.pool, subscription.id).await?;
                    tracing::warn!(
                        subscription_id = %subscription.id,
                        removed,
                        "push notice not delivered"
                    );
                }
            }
            outcomes.push((subscription.id, outcome));
        }
        Ok(outcomes)
    }
}

/// Stores the current person's subscription as the browser reported it. The endpoint must be an
/// https URL on a public host (see `push::validate_subscription`); the keys must have the right
/// size. The same browser again updates its subscription; a person keeps at most
/// `store::repo::push::MAX_PER_PERSON`.
pub async fn subscribe(
    env: &StaffEnv<'_>,
    person_id: Uuid,
    endpoint: &str,
    p256dh: &str,
    auth: &str,
) -> Result<()> {
    validate_subscription(endpoint, p256dh, auth)
        .map_err(|e| StaffError::Invalid(field_name(e)))?;
    let keys = repo::SubscriptionKeys {
        p256dh: p256dh.to_string(),
        auth: auth.to_string(),
    };
    repo::subscribe(env.pool, env.keys, env.blind, person_id, endpoint, &keys).await?;
    Ok(())
}

fn field_name(error: push::SubscriptionError) -> &'static str {
    match error {
        push::SubscriptionError::Endpoint => "endpoint",
        push::SubscriptionError::P256dh => "p256dh",
        push::SubscriptionError::Auth => "auth",
    }
}

/// Removes the current person's subscription with this endpoint; somebody else's, or an unknown
/// one, is left alone and not reported.
pub async fn unsubscribe(env: &StaffEnv<'_>, person_id: Uuid, endpoint: &str) -> Result<()> {
    repo::unsubscribe(env.pool, env.blind, person_id, endpoint).await?;
    Ok(())
}

/// Whether the person has at least one subscription.
pub async fn status(env: &StaffEnv<'_>, person_id: Uuid) -> Result<bool> {
    Ok(repo::has_any(env.pool, person_id).await?)
}

#[cfg(test)]
pub(super) mod testing {
    use std::sync::Mutex;

    use push::{Outcome, Target, Transport};

    /// Records what would have been sent and answers with a fixed outcome.
    pub struct Recording {
        pub outcome: Outcome,
        pub sent: Mutex<Vec<(String, Vec<u8>)>>,
    }

    impl Recording {
        pub fn new(outcome: Outcome) -> Self {
            Self {
                outcome,
                sent: Mutex::new(Vec::new()),
            }
        }

        pub fn endpoints(&self) -> Vec<String> {
            self.sent
                .lock()
                .unwrap()
                .iter()
                .map(|(endpoint, _)| endpoint.clone())
                .collect()
        }
    }

    impl Transport for Recording {
        async fn deliver(&self, target: &Target, payload: &[u8]) -> Outcome {
            self.sent
                .lock()
                .unwrap()
                .push((target.endpoint.clone(), payload.to_vec()));
            self.outcome
        }
    }
}

#[cfg(test)]
mod tests {
    use crypto::{BlindIndexKey, generate_key_line};
    use store::repo::person;

    use super::testing::Recording;
    use super::*;

    /// A real P-256 point (the generator) and an authentication secret, base64url.
    const POINT: &str =
        "BGsX0fLhLEJH-Lzm5WOkQPJ3A32BLeszoPShOUXYmMKWT-NC4v4af5uO5-tKfA-eFivOM1drMV7Oy7ZAaDe_UfU";
    const AUTH: &str = "_ordMnz7uTCmrpBTeUV4Bw";
    const ENDPOINT: &str = "https://push.example.org/send/zeer-geheim-token-123";

    struct Keys(Arc<DataKeys>, BlindIndexKey);

    fn keys() -> Keys {
        Keys(
            Arc::new(DataKeys::parse(&generate_key_line(1)).unwrap()),
            BlindIndexKey::parse(&generate_key_line(1)).unwrap(),
        )
    }

    fn env<'a>(pool: &'a PgPool, k: &'a Keys) -> StaffEnv<'a> {
        StaffEnv {
            pool,
            keys: &k.0,
            blind: &k.1,
            app_origin: "https://tijd.example.org",
        }
    }

    async fn person_id(pool: &PgPool, k: &Keys, name: &str) -> Uuid {
        person::create_person(pool, &k.0, &k.1, name, None)
            .await
            .unwrap()
            .id
    }

    async fn subscription_count(pool: &PgPool) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM push_subscription")
            .fetch_one(pool)
            .await
            .unwrap()
    }

    fn notice() -> Notice {
        Notice {
            title: "Titel".into(),
            body: "Tekst".into(),
            url: "/".into(),
            tag: "test".into(),
        }
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn subscribing_validates_endpoint_and_keys(pool: PgPool) {
        let k = keys();
        let e = env(&pool, &k);
        let p = person_id(&pool, &k, "Jan Peeters").await;
        let refused = |field| Err(StaffError::Invalid(field));
        for bad in [
            "http://push.example.org/x",
            "https://127.0.0.1/x",
            "https://[::1]/x",
            "https://10.0.0.5/x",
            "https://169.254.169.254/latest",
            "https://localhost/x",
            "https://push.example.org:8443/x",
        ] {
            assert_eq!(
                subscribe(&e, p, bad, POINT, AUTH).await,
                refused("endpoint"),
                "{bad}"
            );
        }
        assert_eq!(
            subscribe(&e, p, ENDPOINT, "AAAA", AUTH).await,
            refused("p256dh")
        );
        assert_eq!(
            subscribe(&e, p, ENDPOINT, POINT, "AAAA").await,
            refused("auth")
        );
        assert_eq!(subscription_count(&pool).await, 0);
        subscribe(&e, p, ENDPOINT, POINT, AUTH).await.unwrap();
        assert!(status(&e, p).await.unwrap());
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn subscribing_twice_is_idempotent_and_capped(pool: PgPool) {
        let k = keys();
        let e = env(&pool, &k);
        let p = person_id(&pool, &k, "Jan Peeters").await;
        for _ in 0..3 {
            subscribe(&e, p, ENDPOINT, POINT, AUTH).await.unwrap();
        }
        assert_eq!(subscription_count(&pool).await, 1);
        for n in 0..15 {
            let endpoint = format!("https://push.example.org/send/{n}");
            subscribe(&e, p, &endpoint, POINT, AUTH).await.unwrap();
        }
        assert_eq!(
            subscription_count(&pool).await,
            repo::MAX_PER_PERSON,
            "the oldest are dropped"
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn unsubscribing_only_removes_the_own_subscription(pool: PgPool) {
        let k = keys();
        let e = env(&pool, &k);
        let p = person_id(&pool, &k, "Jan Peeters").await;
        let q = person_id(&pool, &k, "Els Janssens").await;
        subscribe(&e, p, ENDPOINT, POINT, AUTH).await.unwrap();
        unsubscribe(&e, q, ENDPOINT).await.unwrap();
        assert!(status(&e, p).await.unwrap());
        unsubscribe(&e, p, ENDPOINT).await.unwrap();
        assert!(!status(&e, p).await.unwrap());
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn the_endpoint_is_not_in_the_database_in_plaintext(pool: PgPool) {
        let k = keys();
        let e = env(&pool, &k);
        let p = person_id(&pool, &k, "Jan Peeters").await;
        subscribe(&e, p, ENDPOINT, POINT, AUTH).await.unwrap();
        let tables: Vec<String> = sqlx::query_scalar(
            "SELECT table_name::text FROM information_schema.tables \
             WHERE table_schema = 'public' AND table_type = 'BASE TABLE'",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        let mut dump = String::new();
        for table in tables {
            let rows: Option<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                "SELECT string_agg(t::text, ' ') FROM \"{table}\" t"
            )))
            .fetch_one(&pool)
            .await
            .unwrap();
            dump.push_str(&rows.unwrap_or_default());
        }
        let dump = dump.to_lowercase();
        assert!(
            dump.contains(&p.to_string()),
            "the dump covers push_subscription"
        );
        let (point, auth) = (POINT.to_lowercase(), AUTH.to_lowercase());
        for needle in [
            "zeer-geheim-token",
            "push.example.org",
            point.as_str(),
            auth.as_str(),
        ] {
            assert!(!dump.contains(needle), "plaintext {needle} in the database");
        }
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_delivered_notice_is_recorded_and_carries_the_payload(pool: PgPool) {
        let k = keys();
        let e = env(&pool, &k);
        let p = person_id(&pool, &k, "Jan Peeters").await;
        subscribe(&e, p, ENDPOINT, POINT, AUTH).await.unwrap();
        let transport = Arc::new(Recording::new(Outcome::Delivered));
        let sender = Sender::new(pool.clone(), k.0.clone(), transport.clone());
        let outcomes = sender.send(p, &notice()).await.unwrap();
        assert_eq!(outcomes.len(), 1);
        assert_eq!(outcomes[0].1, Outcome::Delivered);
        assert_eq!(transport.endpoints(), vec![ENDPOINT.to_string()]);
        assert_eq!(
            transport.sent.lock().unwrap()[0].1,
            notice().to_bytes(),
            "the payload is the notice as JSON"
        );
        let succeeded: bool =
            sqlx::query_scalar("SELECT last_success_at IS NOT NULL FROM push_subscription")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert!(succeeded);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_gone_answer_deletes_the_subscription(pool: PgPool) {
        let k = keys();
        let e = env(&pool, &k);
        let p = person_id(&pool, &k, "Jan Peeters").await;
        subscribe(&e, p, ENDPOINT, POINT, AUTH).await.unwrap();
        let sender = Sender::new(
            pool.clone(),
            k.0.clone(),
            Arc::new(Recording::new(Outcome::Gone)),
        );
        let outcomes = sender.send(p, &notice()).await.unwrap();
        assert_eq!(outcomes[0].1, Outcome::Gone);
        assert_eq!(subscription_count(&pool).await, 0);
        // Nothing left to send to.
        assert!(sender.send(p, &notice()).await.unwrap().is_empty());
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_failed_answer_counts_and_keeps_the_subscription(pool: PgPool) {
        let k = keys();
        let e = env(&pool, &k);
        let p = person_id(&pool, &k, "Jan Peeters").await;
        subscribe(&e, p, ENDPOINT, POINT, AUTH).await.unwrap();
        let sender = Sender::new(
            pool.clone(),
            k.0.clone(),
            Arc::new(Recording::new(Outcome::Failed)),
        );
        sender.send(p, &notice()).await.unwrap();
        let failed: i32 = sqlx::query_scalar("SELECT failed_count FROM push_subscription")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(failed, 1);
    }

    #[test]
    fn the_config_reports_availability() {
        let off = config_of(None);
        assert!(!off.available && off.public_key.is_none());
    }
}
