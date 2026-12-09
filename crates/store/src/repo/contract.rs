//! Contract minutes and personal break minutes per weekday (`work_schedule`). Not personal data in
//! itself, but only HR and admins change it.

use std::collections::HashMap;

use chrono::{Datelike, NaiveDate};
use sqlx::{PgConnection, PgExecutor};
use uuid::Uuid;

use super::Result;

/// Minutes per ISO weekday, Monday first.
pub type Schedule = [u32; 7];

/// Personal break minutes per ISO weekday, Monday first; `None` follows the site's break.
pub type Breaks = [Option<u32>; 7];

/// Replaces the person's schedule. Takes a connection so it can share the audit transaction.
pub async fn set_schedule(
    conn: &mut PgConnection,
    person_id: Uuid,
    minutes: &Schedule,
) -> Result<()> {
    for (i, m) in minutes.iter().enumerate() {
        sqlx::query(
            "INSERT INTO work_schedule (person_id, weekday, minutes) VALUES ($1, $2, $3) \
             ON CONFLICT (person_id, weekday) DO UPDATE SET minutes = $3",
        )
        .bind(person_id)
        .bind(i as i16 + 1)
        .bind(i32::try_from(*m).unwrap_or(i32::MAX))
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

/// Schedules of the given people; people without a contract are absent.
pub async fn schedules<'e>(
    executor: impl PgExecutor<'e>,
    person_ids: &[Uuid],
) -> Result<HashMap<Uuid, Schedule>> {
    let rows: Vec<(Uuid, i16, i32)> = sqlx::query_as(
        "SELECT person_id, weekday, minutes FROM work_schedule WHERE person_id = ANY($1)",
    )
    .bind(person_ids)
    .fetch_all(executor)
    .await?;
    let mut out: HashMap<Uuid, Schedule> = HashMap::new();
    for (person, weekday, minutes) in rows {
        if let Some(slot) = usize::try_from(weekday - 1)
            .ok()
            .and_then(|i| out.entry(person).or_default().get_mut(i))
        {
            *slot = u32::try_from(minutes).unwrap_or(0);
        }
    }
    Ok(out)
}

/// The contract minutes and the personal break (if given) of one person on `date`; without a
/// schedule row `(0, None)`. One query, for the paths that look at a single day.
pub async fn day_terms<'e>(
    executor: impl PgExecutor<'e>,
    person_id: Uuid,
    date: NaiveDate,
) -> Result<(u32, Option<u32>)> {
    let row: Option<(i32, Option<i16>)> = sqlx::query_as(
        "SELECT minutes, break_minutes FROM work_schedule WHERE person_id = $1 AND weekday = $2",
    )
    .bind(person_id)
    .bind(date.weekday().number_from_monday() as i16)
    .fetch_optional(executor)
    .await?;
    Ok(row.map_or((0, None), |(minutes, personal)| {
        (
            u32::try_from(minutes).unwrap_or(0),
            personal.and_then(|m| u32::try_from(m).ok()),
        )
    }))
}

/// Replaces the person's personal breaks; the person's schedule rows must exist (see
/// [`set_schedule`], call it first). Takes a connection so it can share the audit transaction.
pub async fn set_breaks(conn: &mut PgConnection, person_id: Uuid, breaks: &Breaks) -> Result<()> {
    for (i, m) in breaks.iter().enumerate() {
        sqlx::query(
            "UPDATE work_schedule SET break_minutes = $3 WHERE person_id = $1 AND weekday = $2",
        )
        .bind(person_id)
        .bind(i as i16 + 1)
        .bind(m.map(|m| i16::try_from(m).unwrap_or(i16::MAX)))
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

/// Personal breaks of the given people; people without any are absent (their days follow the
/// site's break).
pub async fn breaks<'e>(
    executor: impl PgExecutor<'e>,
    person_ids: &[Uuid],
) -> Result<HashMap<Uuid, Breaks>> {
    let rows: Vec<(Uuid, i16, i16)> = sqlx::query_as(
        "SELECT person_id, weekday, break_minutes FROM work_schedule \
         WHERE person_id = ANY($1) AND break_minutes IS NOT NULL",
    )
    .bind(person_ids)
    .fetch_all(executor)
    .await?;
    let mut out: HashMap<Uuid, Breaks> = HashMap::new();
    for (person, weekday, minutes) in rows {
        if let Some(slot) = usize::try_from(weekday - 1)
            .ok()
            .and_then(|i| out.entry(person).or_default().get_mut(i))
        {
            *slot = u32::try_from(minutes).ok();
        }
    }
    Ok(out)
}
