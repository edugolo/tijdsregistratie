//! The first notice: "forgot to stop". Every few minutes, when Web Push is configured or the
//! e-mail channel is on, it looks at the people a notice can reach (a subscription, or an e-mail
//! address when there is no Web Push for them) and nudges the ones whose day is still open past
//! the moment `domain::forgot_stop_since` decides (the contract plus margin plus a grace, or the
//! organisation's "Niet gestopt na" moment, whichever comes first). The decision reuses the
//! day computation behind "Vandaag" (`staff::day_statuses`), so days off, the margin of the school
//! of the day and the break rule are those of the rest of the app.
//!
//! A person gets the notice at most once per day: the `push_notice_sent` row is claimed first, so
//! several app instances never both send it.

use std::time::Duration;

use chrono::{DateTime, Utc};
use i18n_embed_fl::fl;
use push::{Notice, Transport};
use store::repo::push as repo;
use store::repo::settings;

use super::hours::local_date;
use super::push::{Deliveries, MAX_PER_RUN, Sender, spawn_scheduler};
use super::signals;
use super::staff::{Result, StaffEnv, day_statuses};
use super::state::AppState;
use crate::client::i18n::LANGUAGE_LOADER;

/// The kind of this notice in `push_notice_sent`, and the notification tag (a second one replaces
/// the first instead of stacking).
pub const KIND: &str = "forgot-stop";
const RUN_EVERY: Duration = Duration::from_secs(5 * 60);
const FIRST_RUN_AFTER: Duration = Duration::from_secs(30);

/// Starts the background task. A run does nothing while neither Web Push is configured nor the
/// e-mail channel switched on. Must be called inside the tokio runtime.
pub fn spawn(state: &AppState) {
    tracing::info!(web_push = state.push.is_some(), "notice schedulers started");
    let state = state.clone();
    spawn_scheduler("forgot-stop", FIRST_RUN_AFTER, RUN_EVERY, move || {
        let state = state.clone();
        let sender = state.sender.clone();
        async move {
            let env = StaffEnv::new(&state);
            run_once(&env, &sender, Utc::now()).await
        }
    });
}

/// The notice for somebody who started at `start` (local `HH:MM`) and has not stopped.
pub fn notice(start: &str) -> Notice {
    Notice {
        title: fl!(LANGUAGE_LOADER, "push-forgot-stop-title"),
        body: fl!(LANGUAGE_LOADER, "push-forgot-stop-body", start = start),
        url: "/".to_string(),
        tag: KIND.to_string(),
    }
}

/// One run at `now`: sends the notice to everybody who should get it and has not got it today, at
/// most [`MAX_PER_RUN`] people (the rest follow in the next run). A claim is given back when
/// nothing could be delivered, so the next run tries again. Returns how many people it reached
/// (a browser or an e-mail address).
pub async fn run_once<T: Transport + 'static>(
    env: &StaffEnv<'_>,
    sender: &Sender<T>,
    now: DateTime<Utc>,
) -> Result<usize> {
    let channels = sender.channels().await;
    if !channels.push && !channels.email {
        return Ok(0);
    }
    let people = repo::reachable_people(env.pool, channels).await?;
    let statuses = day_statuses(env, &people, now).await?;
    let tz = settings::get_settings(env.pool).await?.timezone;
    let today = local_date(tz, now);
    let mut deliveries = Deliveries::default();
    let mut claimed = 0;
    for (person, status) in people.into_iter().zip(statuses) {
        let Some(since) = status.forgot_stop else {
            continue;
        };
        if claimed >= MAX_PER_RUN {
            break;
        }
        // An error for one person never ends the run: the notices already queued must finish.
        match repo::claim_notice(env.pool, person, KIND, today).await {
            Ok(true) => {}
            Ok(false) => continue,
            Err(e) => {
                tracing::warn!(error = %e, "forgot-stop claim failed");
                continue;
            }
        }
        claimed += 1;
        let pool = env.pool.clone();
        deliveries.add(
            sender,
            person,
            notice(&signals::clock(since, tz)),
            async move {
                if let Err(e) = repo::release_notice(&pool, person, KIND, today).await {
                    tracing::warn!(error = %e, "forgot-stop claim not released");
                }
            },
        );
    }
    Ok(deliveries.finish().await)
}

#[cfg(test)]
mod tests {
    use chrono::{NaiveDate, TimeZone};
    use push::Outcome;
    use sqlx::PgPool;
    use store::repo::role::{self, Role};
    use store::repo::site::{SiteInput, ZonePolicy};
    use store::repo::{contract, day_off, person, site};
    use uuid::Uuid;

    use super::*;
    use crate::server::mail::MailError;
    use crate::server::mail::testing::{
        RecordingMailer, channel as mail_channel, give_address, switch_on,
    };
    use crate::server::push as channel;
    use crate::server::push::testing::{AUTH, Fixture, POINT, env, fixture, recording_sender};

    /// Tuesday 10 March 2026 at `h:m` UTC (Brussels is UTC+1 then).
    fn at(h: u32, m: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 3, 10, h, m, 0).unwrap()
    }

    async fn mk_site(pool: &PgPool, f: &Fixture) -> Uuid {
        site::create_site(
            pool,
            &f.keys,
            &SiteInput {
                name: "School A".into(),
                address: None,
                lat: Some(51.0),
                lng: Some(4.0),
                radius_m: 100.0,
                break_minutes: 0,
                break_after_minutes: 0,
                zone_policy: ZonePolicy::Flag,
                active: true,
            },
        )
        .await
        .unwrap()
        .id
    }

    /// An employee of `site_id` with a weekday contract of `minutes` (none for 0), a push
    /// subscription and a start at `start`.
    async fn started(
        pool: &PgPool,
        f: &Fixture,
        site_id: Uuid,
        name: &str,
        minutes: u32,
        start: DateTime<Utc>,
    ) -> Uuid {
        let id = person::create_person(pool, &f.keys, &f.blind, name, None)
            .await
            .unwrap()
            .id;
        role::assign(pool, id, Role::Employee, Some(site_id), None)
            .await
            .unwrap();
        // The tests work on a fixed date in the past: the person existed long before it.
        sqlx::query("UPDATE person SET created_at = '2026-01-01 00:00:00+00' WHERE id = $1")
            .bind(id)
            .execute(pool)
            .await
            .unwrap();
        if minutes > 0 {
            let mut conn = pool.acquire().await.unwrap();
            let week = [minutes, minutes, minutes, minutes, minutes, 0, 0];
            contract::set_schedule(&mut conn, id, &week).await.unwrap();
        }
        let endpoint = format!("https://push.example.org/send/{id}");
        channel::subscribe(&env(pool, f), id, &endpoint, POINT, AUTH)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO time_event (id, person_id, kind, server_ts, zone_status, site_id) \
             VALUES ($1, $2, 'start', $3, 'in_zone', $4)",
        )
        .bind(Uuid::new_v4())
        .bind(id)
        .bind(start)
        .bind(site_id)
        .execute(pool)
        .await
        .unwrap();
        id
    }

    async fn sent_rows(pool: &PgPool) -> Vec<Uuid> {
        sqlx::query_scalar("SELECT person_id FROM push_notice_sent WHERE kind = $1")
            .bind(KIND)
            .fetch_all(pool)
            .await
            .unwrap()
    }

    #[test]
    fn the_notice_is_dutch_and_names_the_start() {
        let n = notice("07:42");
        assert_eq!(n.title, "Nog aan het werk?");
        assert_eq!(
            n.body,
            "Je bent om 07:42 gestart en nog niet gestopt. Vergeten te stoppen?"
        );
        assert_eq!((n.url.as_str(), n.tag.as_str()), ("/", "forgot-stop"));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn someone_past_the_contract_plus_grace_is_notified_once_per_day(pool: PgPool) {
        let f = fixture();
        let site_id = mk_site(&pool, &f).await;
        let over = started(&pool, &f, site_id, "Jan Peeters", 480, at(7, 0)).await;
        let under = started(&pool, &f, site_id, "Els Janssens", 480, at(8, 0)).await;
        let (sender, transport) = recording_sender(&pool, &f, Outcome::Delivered);
        let e = env(&pool, &f);

        // 15:29: Jan worked 8 h 29, one minute short of contract plus the 30 minutes grace.
        assert_eq!(run_once(&e, &sender, at(15, 29)).await.unwrap(), 0);
        assert!(sent_rows(&pool).await.is_empty());

        // 15:30: exactly there. Els (started an hour later) is not yet.
        assert_eq!(run_once(&e, &sender, at(15, 30)).await.unwrap(), 1);
        assert_eq!(sent_rows(&pool).await, vec![over]);
        assert_eq!(transport.endpoints().len(), 1);
        let payload = String::from_utf8(transport.sent.lock().unwrap()[0].1.clone()).unwrap();
        assert!(payload.contains("Nog aan het werk?") && payload.contains("08:00"));

        // Every run after that, also with the tick running twice: no second notice for Jan.
        assert_eq!(run_once(&e, &sender, at(15, 35)).await.unwrap(), 0);
        assert_eq!(run_once(&e, &sender, at(15, 35)).await.unwrap(), 0);
        assert_eq!(transport.endpoints().len(), 1);

        // Later Els crosses her own threshold.
        assert_eq!(run_once(&e, &sender, at(16, 30)).await.unwrap(), 1);
        let mut rows = sent_rows(&pool).await;
        rows.sort();
        let mut want = vec![over, under];
        want.sort();
        assert_eq!(rows, want);
        assert_eq!(transport.endpoints().len(), 2);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_day_off_has_no_contract_threshold(pool: PgPool) {
        let f = fixture();
        let site_id = mk_site(&pool, &f).await;
        let p = started(&pool, &f, site_id, "Jan Peeters", 480, at(7, 0)).await;
        let day = NaiveDate::from_ymd_opt(2026, 3, 10).unwrap();
        day_off::create(&pool, None, day, day, "Vrije dag", p)
            .await
            .unwrap();
        let (sender, transport) = recording_sender(&pool, &f, Outcome::Delivered);
        let e = env(&pool, &f);
        // Well past 8 h 30 of work, but the contract counts as 0 today.
        assert_eq!(run_once(&e, &sender, at(17, 0)).await.unwrap(), 0);
        assert!(sent_rows(&pool).await.is_empty() && transport.endpoints().is_empty());
        // The "Niet gestopt na" moment (12 h by default) still applies.
        assert_eq!(run_once(&e, &sender, at(19, 0)).await.unwrap(), 1);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn without_a_contract_the_missing_stop_moment_decides(pool: PgPool) {
        let f = fixture();
        let site_id = mk_site(&pool, &f).await;
        let p = started(&pool, &f, site_id, "Jan Peeters", 0, at(7, 0)).await;
        let (sender, _) = recording_sender(&pool, &f, Outcome::Delivered);
        let e = env(&pool, &f);
        assert_eq!(run_once(&e, &sender, at(18, 59)).await.unwrap(), 0);
        assert_eq!(run_once(&e, &sender, at(19, 0)).await.unwrap(), 1);
        assert_eq!(sent_rows(&pool).await, vec![p]);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_stopped_day_and_a_missing_subscription_get_nothing(pool: PgPool) {
        let f = fixture();
        let site_id = mk_site(&pool, &f).await;
        let stopped = started(&pool, &f, site_id, "Jan Peeters", 480, at(7, 0)).await;
        sqlx::query(
            "INSERT INTO time_event (id, person_id, kind, server_ts, zone_status, site_id) \
             VALUES ($1, $2, 'stop', $3, 'in_zone', $4)",
        )
        .bind(Uuid::new_v4())
        .bind(stopped)
        .bind(at(15, 0))
        .bind(site_id)
        .execute(&pool)
        .await
        .unwrap();
        // Over the threshold but never opted in.
        let quiet = started(&pool, &f, site_id, "Els Janssens", 480, at(7, 0)).await;
        sqlx::query("DELETE FROM push_subscription WHERE person_id = $1")
            .bind(quiet)
            .execute(&pool)
            .await
            .unwrap();
        let (sender, transport) = recording_sender(&pool, &f, Outcome::Delivered);
        assert_eq!(
            run_once(&env(&pool, &f), &sender, at(20, 0)).await.unwrap(),
            0
        );
        assert!(sent_rows(&pool).await.is_empty() && transport.endpoints().is_empty());
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_gone_subscription_is_deleted_and_the_claim_given_back(pool: PgPool) {
        let f = fixture();
        let site_id = mk_site(&pool, &f).await;
        let p = started(&pool, &f, site_id, "Jan Peeters", 480, at(7, 0)).await;
        let (sender, _) = recording_sender(&pool, &f, Outcome::Gone);
        assert_eq!(
            run_once(&env(&pool, &f), &sender, at(16, 0)).await.unwrap(),
            0
        );
        assert!(!channel::status(&env(&pool, &f), p).await.unwrap());
        assert!(sent_rows(&pool).await.is_empty());
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_failed_delivery_leaves_no_claim_so_the_next_run_retries(pool: PgPool) {
        let f = fixture();
        let site_id = mk_site(&pool, &f).await;
        let p = started(&pool, &f, site_id, "Jan Peeters", 480, at(7, 0)).await;
        let (failing, _) = recording_sender(&pool, &f, Outcome::Failed);
        let e = env(&pool, &f);
        assert_eq!(run_once(&e, &failing, at(16, 0)).await.unwrap(), 0);
        assert!(sent_rows(&pool).await.is_empty());
        // The push service is back: the next run delivers, and that claim stays.
        let (working, transport) = recording_sender(&pool, &f, Outcome::Delivered);
        assert_eq!(run_once(&e, &working, at(16, 5)).await.unwrap(), 1);
        assert_eq!(sent_rows(&pool).await, vec![p]);
        assert_eq!(transport.endpoints().len(), 1);
    }

    /// Takes the person's subscription away, so only an e-mail address can reach them.
    async fn drop_subscription(pool: &PgPool, id: Uuid) {
        sqlx::query("DELETE FROM push_subscription WHERE person_id = $1")
            .bind(id)
            .execute(pool)
            .await
            .unwrap();
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn with_the_email_channel_off_nobody_is_mailed(pool: PgPool) {
        let f = fixture();
        let site_id = mk_site(&pool, &f).await;
        let p = started(&pool, &f, site_id, "Jan Peeters", 480, at(7, 0)).await;
        drop_subscription(&pool, p).await;
        give_address(&pool, &f.keys, p, "jan@example.org").await;
        let mailer = RecordingMailer::new(Ok(()));
        let (sender, transport) = recording_sender(&pool, &f, Outcome::Delivered);
        let sender = sender.with_mail(mail_channel(&mailer));
        assert_eq!(
            run_once(&env(&pool, &f), &sender, at(16, 0)).await.unwrap(),
            0
        );
        assert!(mailer.recipients().is_empty() && transport.endpoints().is_empty());
        assert!(sent_rows(&pool).await.is_empty());
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn somebody_with_a_subscription_gets_push_and_no_mail(pool: PgPool) {
        let f = fixture();
        let site_id = mk_site(&pool, &f).await;
        let p = started(&pool, &f, site_id, "Jan Peeters", 480, at(7, 0)).await;
        give_address(&pool, &f.keys, p, "jan@example.org").await;
        switch_on(&pool, &f.keys).await;
        let mailer = RecordingMailer::new(Ok(()));
        let (sender, transport) = recording_sender(&pool, &f, Outcome::Delivered);
        let sender = sender.with_mail(mail_channel(&mailer));
        assert_eq!(
            run_once(&env(&pool, &f), &sender, at(16, 0)).await.unwrap(),
            1
        );
        assert_eq!(transport.endpoints().len(), 1);
        assert!(mailer.recipients().is_empty());
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn somebody_without_a_subscription_gets_one_mail_and_keeps_the_claim(pool: PgPool) {
        let f = fixture();
        let site_id = mk_site(&pool, &f).await;
        let p = started(&pool, &f, site_id, "Jan Peeters", 480, at(7, 0)).await;
        drop_subscription(&pool, p).await;
        // Over the threshold but without an address: nothing to send to.
        let quiet = started(&pool, &f, site_id, "Els Janssens", 480, at(7, 0)).await;
        drop_subscription(&pool, quiet).await;
        give_address(&pool, &f.keys, p, "jan@example.org").await;
        switch_on(&pool, &f.keys).await;
        let mailer = RecordingMailer::new(Ok(()));
        let (sender, transport) = recording_sender(&pool, &f, Outcome::Delivered);
        let sender = sender.with_mail(mail_channel(&mailer));
        let e = env(&pool, &f);
        assert_eq!(run_once(&e, &sender, at(16, 0)).await.unwrap(), 1);
        assert_eq!(mailer.recipients(), vec!["jan@example.org".to_string()]);
        let mail = mailer.sent.lock().unwrap()[0].clone();
        assert_eq!(mail.subject, "Nog aan het werk?");
        assert!(mail.body.contains("08:00"));
        assert!(mail.body.contains("https://tijd.example.org/"));
        assert_eq!(sent_rows(&pool).await, vec![p]);
        assert!(transport.endpoints().is_empty());
        // Once per day, also by mail.
        assert_eq!(run_once(&e, &sender, at(16, 5)).await.unwrap(), 0);
        assert_eq!(mailer.recipients().len(), 1);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_failed_mail_gives_the_claim_back_so_the_next_run_retries(pool: PgPool) {
        let f = fixture();
        let site_id = mk_site(&pool, &f).await;
        let p = started(&pool, &f, site_id, "Jan Peeters", 480, at(7, 0)).await;
        drop_subscription(&pool, p).await;
        give_address(&pool, &f.keys, p, "jan@example.org").await;
        switch_on(&pool, &f.keys).await;
        let e = env(&pool, &f);
        let failing = RecordingMailer::new(Err(MailError::Failed));
        let (sender, _) = recording_sender(&pool, &f, Outcome::Delivered);
        let sender = sender.with_mail(mail_channel(&failing));
        assert_eq!(run_once(&e, &sender, at(16, 0)).await.unwrap(), 0);
        assert!(sent_rows(&pool).await.is_empty());
        let working = RecordingMailer::new(Ok(()));
        let sender = sender.with_mail(mail_channel(&working));
        assert_eq!(run_once(&e, &sender, at(16, 5)).await.unwrap(), 1);
        assert_eq!(sent_rows(&pool).await, vec![p]);
        assert_eq!(working.recipients().len(), 1);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_mail_the_server_refuses_for_good_keeps_the_claim(pool: PgPool) {
        let f = fixture();
        let site_id = mk_site(&pool, &f).await;
        let p = started(&pool, &f, site_id, "Jan Peeters", 480, at(7, 0)).await;
        drop_subscription(&pool, p).await;
        give_address(&pool, &f.keys, p, "jan@example.org").await;
        switch_on(&pool, &f.keys).await;
        let e = env(&pool, &f);
        let refusing = RecordingMailer::new(Err(MailError::Invalid));
        let (sender, _) = recording_sender(&pool, &f, Outcome::Delivered);
        let sender = sender.with_mail(mail_channel(&refusing));
        assert_eq!(run_once(&e, &sender, at(16, 0)).await.unwrap(), 0);
        // Tried once; the claim stays, so the next run does not try again.
        assert_eq!(sent_rows(&pool).await, vec![p]);
        assert_eq!(run_once(&e, &sender, at(16, 5)).await.unwrap(), 0);
        assert_eq!(refusing.recipients().len(), 1);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn an_unconfirmed_address_gets_no_mail(pool: PgPool) {
        let f = fixture();
        let site_id = mk_site(&pool, &f).await;
        let p = started(&pool, &f, site_id, "Jan Peeters", 480, at(7, 0)).await;
        drop_subscription(&pool, p).await;
        store::repo::person::set_pending_email(&pool, &f.keys, p, "jan@example.org")
            .await
            .unwrap();
        switch_on(&pool, &f.keys).await;
        let mailer = RecordingMailer::new(Ok(()));
        let (sender, _) = recording_sender(&pool, &f, Outcome::Delivered);
        let sender = sender.with_mail(mail_channel(&mailer));
        assert_eq!(
            run_once(&env(&pool, &f), &sender, at(16, 0)).await.unwrap(),
            0
        );
        assert!(mailer.recipients().is_empty());
        assert!(sent_rows(&pool).await.is_empty());
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn after_the_first_failed_mail_the_run_skips_mail_and_gives_the_claims_back(
        pool: PgPool,
    ) {
        let f = fixture();
        let site_id = mk_site(&pool, &f).await;
        for name in [
            "Jan Peeters",
            "Els Janssens",
            "Piet Maes",
            "Sofie Claes",
            "Tom Wouters",
        ] {
            let p = started(&pool, &f, site_id, name, 480, at(7, 0)).await;
            drop_subscription(&pool, p).await;
            give_address(&pool, &f.keys, p, &format!("{}@example.org", name.len())).await;
        }
        switch_on(&pool, &f.keys).await;
        let failing = RecordingMailer::new(Err(MailError::Failed));
        let (sender, _) = recording_sender(&pool, &f, Outcome::Delivered);
        let sender = sender.with_mail(mail_channel(&failing));
        assert_eq!(
            run_once(&env(&pool, &f), &sender, at(16, 0)).await.unwrap(),
            0
        );
        // At most the two mails that were in flight together reached the server.
        assert!(
            failing.recipients().len() <= 2,
            "{}",
            failing.recipients().len()
        );
        assert!(
            sent_rows(&pool).await.is_empty(),
            "every claim is given back"
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_server_wide_refusal_drops_nobody_and_stops_the_run(pool: PgPool) {
        let f = fixture();
        let site_id = mk_site(&pool, &f).await;
        for name in [
            "Jan Peeters",
            "Els Janssens",
            "Piet Maes",
            "Sofie Claes",
            "Tom Wouters",
        ] {
            let p = started(&pool, &f, site_id, name, 480, at(7, 0)).await;
            drop_subscription(&pool, p).await;
            give_address(&pool, &f.keys, p, &format!("{}@example.org", name.len())).await;
        }
        switch_on(&pool, &f.keys).await;
        // A refused login or sender says nothing about the recipients: nobody is dropped.
        let refusing = RecordingMailer::new(Err(MailError::Config));
        let (sender, _) = recording_sender(&pool, &f, Outcome::Delivered);
        let sender = sender.with_mail(mail_channel(&refusing));
        let e = env(&pool, &f);
        assert_eq!(run_once(&e, &sender, at(16, 0)).await.unwrap(), 0);
        assert!(
            refusing.recipients().len() <= 2,
            "{}",
            refusing.recipients().len()
        );
        assert!(
            sent_rows(&pool).await.is_empty(),
            "every claim is given back"
        );
        // Once the settings are right, everybody gets their mail.
        let working = RecordingMailer::new(Ok(()));
        let sender = sender.with_mail(mail_channel(&working));
        assert_eq!(run_once(&e, &sender, at(16, 5)).await.unwrap(), 5);
        assert_eq!(sent_rows(&pool).await.len(), 5);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn without_web_push_a_subscription_is_ignored_and_the_address_is_used(pool: PgPool) {
        let f = fixture();
        let site_id = mk_site(&pool, &f).await;
        let p = started(&pool, &f, site_id, "Jan Peeters", 480, at(7, 0)).await;
        give_address(&pool, &f.keys, p, "jan@example.org").await;
        let mailer = RecordingMailer::new(Ok(()));
        let (sender, transport) = recording_sender(&pool, &f, Outcome::Delivered);
        let sender = sender.without_push().with_mail(mail_channel(&mailer));
        let e = env(&pool, &f);
        // Channel off and no Web Push: nothing at all.
        assert_eq!(run_once(&e, &sender, at(16, 0)).await.unwrap(), 0);
        switch_on(&pool, &f.keys).await;
        assert_eq!(run_once(&e, &sender, at(16, 5)).await.unwrap(), 1);
        assert_eq!(mailer.recipients().len(), 1);
        assert!(transport.endpoints().is_empty());
    }
}
