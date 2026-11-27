//! The [`JobStore`] on a redb database.
//!
//! Job ids are stored as the `u128` of their UUIDv7, so keys sort by creation
//! time. The tables are:
//!
//! - `jobs`: job id → record as JSON. Records hold internally tagged enums,
//!   which postcard cannot decode.
//! - `owner_jobs`: (owner, job id) → (), to list the jobs of one principal.
//! - `active_jobs`: job id → () for queued, running and awaiting-input jobs.
//! - `active_keys`: (cache key, job id) → () for active jobs with a key, to
//!   share one execution between equal requests.
//! - `finished_jobs`: (last update in nanoseconds, job id) → () for jobs in a
//!   terminal state, for the retention purge.
//! - `model_ids`: job kind → model ids that workers last reported.
//! - `meta`: the schema version.
//!
//! Every write commits with immediate durability, so a change that returned
//! survives a crash.
//!
//! A record written by an earlier version may hold a spec or result that no
//! longer decodes. Listings skip such records, reading one fails, and the
//! retention purge still removes it, since its index fields decode.

use std::path::Path;

use awm_core::{CacheKey, ErrorCode, JobError, JobId, JobKind, JobState, Principal};
use jiff::Timestamp;
use redb::{
    Database, ReadTransaction, ReadableDatabase, ReadableTable, Table, TableDefinition,
    WriteTransaction,
};
use serde::Deserialize;
use uuid::Uuid;

use super::{JobFilter, JobRecord, JobStore};
use crate::Result;

const JOBS: TableDefinition<u128, &[u8]> = TableDefinition::new("jobs");
const OWNER_JOBS: TableDefinition<(&str, u128), ()> = TableDefinition::new("owner_jobs");
const ACTIVE_JOBS: TableDefinition<u128, ()> = TableDefinition::new("active_jobs");
const ACTIVE_KEYS: TableDefinition<(&str, u128), ()> = TableDefinition::new("active_keys");
const FINISHED_JOBS: TableDefinition<(i128, u128), ()> = TableDefinition::new("finished_jobs");
const MODEL_IDS: TableDefinition<&str, Vec<String>> = TableDefinition::new("model_ids");
const META: TableDefinition<&str, u32> = TableDefinition::new("meta");

const SCHEMA_VERSION_KEY: &str = "schema_version";
const SCHEMA_VERSION: u32 = 1;

/// The [`JobStore`] on a redb database file.
#[derive(Debug)]
pub struct RedbJobStore {
    db: Database,
}

impl RedbJobStore {
    /// Opens or creates the database at `path`, creating missing parent
    /// directories.
    pub fn open(path: &Path) -> Result<Self> {
        let context = |error: &dyn std::fmt::Display| {
            JobError::internal(format!("cannot open {}: {error}", path.display()))
        };
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|error| context(&error))?;
        }
        let db = Database::create(path).map_err(|error| context(&error))?;

        let txn = db.begin_write().or_internal()?;
        {
            let mut meta = txn.open_table(META).or_internal()?;
            let version = meta
                .get(SCHEMA_VERSION_KEY)
                .or_internal()?
                .map(|v| v.value());
            match version {
                None => {
                    meta.insert(SCHEMA_VERSION_KEY, SCHEMA_VERSION)
                        .or_internal()?;
                }
                Some(SCHEMA_VERSION) => {}
                Some(other) => {
                    return Err(context(&format_args!(
                        "unsupported schema version {other}, expected {SCHEMA_VERSION}"
                    )));
                }
            }
            // Create the tables so that read transactions can open them.
            WriteTables::open(&txn)?;
            txn.open_table(MODEL_IDS).or_internal()?;
        }
        txn.commit().or_internal()?;
        tracing::debug!(path = %path.display(), "opened job store");
        Ok(Self { db })
    }

    fn read(&self) -> Result<ReadTransaction> {
        self.db.begin_read().or_internal()
    }
}

impl JobStore for RedbJobStore {
    fn insert(&self, record: &JobRecord) -> Result<()> {
        let txn = self.db.begin_write().or_internal()?;
        {
            let mut tables = WriteTables::open(&txn)?;
            if tables.jobs.get(key(record.id)).or_internal()?.is_some() {
                return Err(JobError::internal(format!("job {} exists", record.id)));
            }
            tables.put(record)?;
        }
        txn.commit().or_internal()
    }

    fn get(&self, id: JobId) -> Result<Option<JobRecord>> {
        let txn = self.read()?;
        let jobs = txn.open_table(JOBS).or_internal()?;
        load(&jobs, key(id))
    }

    fn update(
        &self,
        id: JobId,
        change: &mut dyn FnMut(&mut JobRecord) -> Result<()>,
    ) -> Result<JobRecord> {
        // Returning early drops the transaction, which aborts it.
        let txn = self.db.begin_write().or_internal()?;
        let record = {
            let mut tables = WriteTables::open(&txn)?;
            let old = load(&tables.jobs, key(id))?
                .ok_or_else(|| JobError::new(ErrorCode::NotFound, format!("no job {id}")))?;
            let mut record = old.clone();
            change(&mut record)?;
            if record.id != id {
                return Err(JobError::internal(format!(
                    "an update of job {id} changed its id"
                )));
            }
            tables.unindex(&IndexFields::of(&old))?;
            tables.put(&record)?;
            record
        };
        txn.commit().or_internal()?;
        Ok(record)
    }

    fn list(&self, filter: &JobFilter) -> Result<Vec<JobRecord>> {
        let limit = match filter.limit {
            0 => usize::MAX,
            limit => limit,
        };
        let txn = self.read()?;
        let jobs = txn.open_table(JOBS).or_internal()?;
        let mut records = Vec::new();

        if filter.active_only {
            // Few jobs are active, so filtering them by owner is cheap.
            let active = txn.open_table(ACTIVE_JOBS).or_internal()?;
            for entry in active.iter().or_internal()?.rev() {
                if records.len() == limit {
                    break;
                }
                let id = entry.or_internal()?.0.value();
                let Some(record) = load_listed(&jobs, id)? else {
                    continue;
                };
                if filter
                    .owner
                    .as_ref()
                    .is_none_or(|owner| record.owner == *owner)
                {
                    records.push(record);
                }
            }
        } else if let Some(owner) = &filter.owner {
            let owner = owner.to_string();
            let owners = txn.open_table(OWNER_JOBS).or_internal()?;
            let range = owners
                .range((owner.as_str(), u128::MIN)..=(owner.as_str(), u128::MAX))
                .or_internal()?;
            for entry in range.rev().take(limit) {
                let (_, id) = entry.or_internal()?.0.value();
                records.extend(load_listed(&jobs, id)?);
            }
        } else {
            for entry in jobs.iter().or_internal()?.rev() {
                if records.len() == limit {
                    break;
                }
                let (id, bytes) = entry.or_internal()?;
                records.extend(decode_listed(id.value(), bytes.value()));
            }
        }
        Ok(records)
    }

    fn active(&self) -> Result<Vec<JobRecord>> {
        let txn = self.read()?;
        let jobs = txn.open_table(JOBS).or_internal()?;
        let active = txn.open_table(ACTIVE_JOBS).or_internal()?;
        active
            .iter()
            .or_internal()?
            .filter_map(|entry| match entry.or_internal() {
                Ok((id, _)) => load_listed(&jobs, id.value()).transpose(),
                Err(error) => Some(Err(error)),
            })
            .collect()
    }

    fn find_active(&self, cache_key: &CacheKey) -> Result<Option<JobRecord>> {
        let txn = self.read()?;
        let jobs = txn.open_table(JOBS).or_internal()?;
        let keys = txn.open_table(ACTIVE_KEYS).or_internal()?;
        let key = cache_key.as_str();
        let mut range = keys
            .range((key, u128::MIN)..=(key, u128::MAX))
            .or_internal()?;
        match range.next() {
            Some(entry) => {
                let (_, id) = entry.or_internal()?.0.value();
                load_listed(&jobs, id)
            }
            None => Ok(None),
        }
    }

    fn purge_finished(&self, before: Timestamp) -> Result<usize> {
        let txn = self.db.begin_write().or_internal()?;
        let purged = {
            let mut tables = WriteTables::open(&txn)?;
            let ids = tables
                .finished
                .range(..(before.as_nanosecond(), u128::MIN))
                .or_internal()?
                .map(|entry| entry.map(|(key, _)| key.value().1))
                .collect::<Result<Vec<_>, _>>()
                .or_internal()?;
            for &id in &ids {
                let fields = {
                    let bytes = tables
                        .jobs
                        .get(id)
                        .or_internal()?
                        .ok_or_else(|| missing(id))?;
                    IndexFields::decode(bytes.value())?
                };
                tables.unindex(&fields)?;
                tables.jobs.remove(id).or_internal()?;
            }
            ids.len()
        };
        txn.commit().or_internal()?;
        if purged > 0 {
            tracing::info!(purged, before = %before, "purged finished jobs");
        }
        Ok(purged)
    }

    fn model_ids(&self, kind: JobKind) -> Result<Option<Vec<String>>> {
        let txn = self.read()?;
        let table = txn.open_table(MODEL_IDS).or_internal()?;
        Ok(table
            .get(kind.as_str())
            .or_internal()?
            .map(|ids| ids.value()))
    }

    fn set_model_ids(&self, kind: JobKind, ids: &[String]) -> Result<()> {
        let txn = self.db.begin_write().or_internal()?;
        txn.open_table(MODEL_IDS)
            .or_internal()?
            .insert(kind.as_str(), ids.to_vec())
            .or_internal()?;
        txn.commit().or_internal()
    }
}

/// The job table and its indexes, open in one write transaction.
struct WriteTables<'txn> {
    jobs: Table<'txn, u128, &'static [u8]>,
    owners: Table<'txn, (&'static str, u128), ()>,
    active: Table<'txn, u128, ()>,
    keys: Table<'txn, (&'static str, u128), ()>,
    finished: Table<'txn, (i128, u128), ()>,
}

impl<'txn> WriteTables<'txn> {
    fn open(txn: &'txn WriteTransaction) -> Result<Self> {
        Ok(Self {
            jobs: txn.open_table(JOBS).or_internal()?,
            owners: txn.open_table(OWNER_JOBS).or_internal()?,
            active: txn.open_table(ACTIVE_JOBS).or_internal()?,
            keys: txn.open_table(ACTIVE_KEYS).or_internal()?,
            finished: txn.open_table(FINISHED_JOBS).or_internal()?,
        })
    }

    /// Writes `record` and its index entries.
    fn put(&mut self, record: &JobRecord) -> Result<()> {
        let id = key(record.id);
        let bytes = serde_json::to_vec(record).map_err(|error| {
            JobError::internal(format!("cannot encode job {}: {error}", record.id))
        })?;
        self.jobs.insert(id, bytes.as_slice()).or_internal()?;
        let owner = record.owner.to_string();
        self.owners.insert((owner.as_str(), id), ()).or_internal()?;
        if record.state.is_active() {
            self.active.insert(id, ()).or_internal()?;
            if let Some(cache_key) = &record.key {
                self.keys
                    .insert((cache_key.as_str(), id), ())
                    .or_internal()?;
            }
        } else {
            self.finished
                .insert((record.updated_at.as_nanosecond(), id), ())
                .or_internal()?;
        }
        Ok(())
    }

    /// Removes the index entries of a record, leaving the record itself.
    fn unindex(&mut self, record: &IndexFields) -> Result<()> {
        let id = key(record.id);
        let owner = record.owner.to_string();
        self.owners.remove((owner.as_str(), id)).or_internal()?;
        if record.state.is_active() {
            self.active.remove(id).or_internal()?;
            if let Some(cache_key) = &record.key {
                self.keys.remove((cache_key.as_str(), id)).or_internal()?;
            }
        } else {
            self.finished
                .remove((record.updated_at.as_nanosecond(), id))
                .or_internal()?;
        }
        Ok(())
    }
}

fn key(id: JobId) -> u128 {
    id.0.as_u128()
}

fn load(jobs: &impl ReadableTable<u128, &'static [u8]>, id: u128) -> Result<Option<JobRecord>> {
    match jobs.get(id).or_internal()? {
        Some(bytes) => decode(bytes.value()).map(Some),
        None => Ok(None),
    }
}

/// Loads a record that an index names for a listing; `None` for one that
/// does not decode.
fn load_listed(
    jobs: &impl ReadableTable<u128, &'static [u8]>,
    id: u128,
) -> Result<Option<JobRecord>> {
    let bytes = jobs.get(id).or_internal()?.ok_or_else(|| missing(id))?;
    Ok(decode_listed(id, bytes.value()))
}

fn decode_listed(id: u128, bytes: &[u8]) -> Option<JobRecord> {
    match serde_json::from_slice(bytes) {
        Ok(record) => Some(record),
        Err(error) => {
            tracing::debug!(job = %Uuid::from_u128(id), %error, "skipping a job record of an earlier version");
            None
        }
    }
}

fn decode(bytes: &[u8]) -> Result<JobRecord> {
    serde_json::from_slice(bytes).map_err(|error| {
        JobError::new(
            ErrorCode::Unsupported,
            format!("the job was stored by an earlier version and cannot be read: {error}"),
        )
    })
}

fn missing(id: u128) -> JobError {
    JobError::internal(format!(
        "an index names job {} but the job is missing",
        Uuid::from_u128(id)
    ))
}

/// The fields of a record that its index entries use. Unlike whole records,
/// they decode whatever spec or result an earlier version stored.
#[derive(Deserialize)]
struct IndexFields {
    id: JobId,
    owner: Principal,
    key: Option<CacheKey>,
    state: JobState,
    updated_at: Timestamp,
}

impl IndexFields {
    fn of(record: &JobRecord) -> Self {
        Self {
            id: record.id,
            owner: record.owner.clone(),
            key: record.key.clone(),
            state: record.state.clone(),
            updated_at: record.updated_at,
        }
    }

    fn decode(bytes: &[u8]) -> Result<Self> {
        serde_json::from_slice(bytes)
            .map_err(|error| JobError::internal(format!("cannot decode a job record: {error}")))
    }
}

/// Turns database errors into internal job errors.
trait OrInternal<T> {
    fn or_internal(self) -> Result<T>;
}

impl<T, E: Into<redb::Error>> OrInternal<T> for std::result::Result<T, E> {
    fn or_internal(self) -> Result<T> {
        self.map_err(|error| JobError::internal(format!("job store: {}", error.into())))
    }
}

#[cfg(test)]
mod tests {
    use awm_core::spec::{TextFormat, WritingType};
    use awm_core::{JobSpec, SteSpec};
    use jiff::SignedDuration;

    use super::*;

    fn spec(text: &str) -> JobSpec {
        JobSpec::Ste(SteSpec {
            text: text.into(),
            format: TextFormat::Plain,
            writing: WritingType::Procedural,
            technical_nouns: vec![],
            technical_verbs: vec![],
        })
    }

    fn cache_key(spec: &JobSpec) -> CacheKey {
        awm_core::cache_key(spec, &[])
    }

    fn record(owner: &str, text: &str) -> JobRecord {
        let spec = spec(text);
        let key = cache_key(&spec);
        JobRecord::new(
            owner.parse().unwrap(),
            spec,
            Some(key),
            None,
            Timestamp::now(),
        )
    }

    fn open() -> (tempfile::TempDir, RedbJobStore) {
        let dir = tempfile::tempdir().unwrap();
        let store = RedbJobStore::open(&dir.path().join("state/jobs.redb")).unwrap();
        (dir, store)
    }

    fn cancel(store: &RedbJobStore, id: JobId, at: Timestamp) -> JobRecord {
        store
            .update(id, &mut |record| {
                record.state = JobState::Cancelled;
                record.updated_at = at;
                Ok(())
            })
            .unwrap()
    }

    fn ids(records: &[JobRecord]) -> Vec<JobId> {
        records.iter().map(|record| record.id).collect()
    }

    #[test]
    fn insert_get_and_reject_duplicates() {
        let (_dir, store) = open();
        let job = record("alice@h1", "Close the valve.");
        store.insert(&job).unwrap();
        assert_eq!(store.get(job.id).unwrap(), Some(job.clone()));
        assert_eq!(store.get(JobId::new()).unwrap(), None);
        assert!(store.insert(&job).is_err());
    }

    #[test]
    fn failed_update_writes_nothing() {
        let (_dir, store) = open();
        let job = record("alice@h1", "Close the valve.");
        store.insert(&job).unwrap();

        let error = store
            .update(job.id, &mut |record| {
                record.attempts = 7;
                Err(JobError::invalid_input("no"))
            })
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert_eq!(store.get(job.id).unwrap(), Some(job));

        let error = store.update(JobId::new(), &mut |_| Ok(())).unwrap_err();
        assert_eq!(error.code, ErrorCode::NotFound);
    }

    #[test]
    fn indexes_follow_the_state() {
        let (_dir, store) = open();
        let first = record("alice@h1", "Close the valve.");
        let second = record("bob@h2", "Open the valve.");
        store.insert(&first).unwrap();
        store.insert(&second).unwrap();

        let key = first.key.clone().unwrap();
        assert_eq!(store.find_active(&key).unwrap(), Some(first.clone()));
        assert_eq!(ids(&store.active().unwrap()), [first.id, second.id]);

        cancel(&store, first.id, Timestamp::now());
        assert_eq!(store.find_active(&key).unwrap(), None);
        assert_eq!(ids(&store.active().unwrap()), [second.id]);
    }

    #[test]
    fn list_is_newest_first_and_filtered() {
        let (_dir, store) = open();
        let a1 = record("alice@h1", "one");
        let b1 = record("bob@h1", "two");
        let a2 = record("alice@h1", "three");
        let a3 = record("alice@h1", "four");
        for job in [&a1, &b1, &a2, &a3] {
            store.insert(job).unwrap();
        }
        cancel(&store, a3.id, Timestamp::now());

        let alice: Principal = "alice@h1".parse().unwrap();
        let list = |owner: Option<&Principal>, active_only, limit| {
            ids(&store
                .list(&JobFilter {
                    owner: owner.cloned(),
                    active_only,
                    limit,
                })
                .unwrap())
        };
        assert_eq!(list(None, false, 0), [a3.id, a2.id, b1.id, a1.id]);
        assert_eq!(list(None, false, 2), [a3.id, a2.id]);
        assert_eq!(list(Some(&alice), false, 0), [a3.id, a2.id, a1.id]);
        assert_eq!(list(Some(&alice), true, 0), [a2.id, a1.id]);
        assert_eq!(list(Some(&alice), true, 1), [a2.id]);
        assert_eq!(list(None, true, 0), [a2.id, b1.id, a1.id]);
    }

    #[test]
    fn purge_deletes_old_finished_jobs() {
        let (_dir, store) = open();
        let now = Timestamp::now();
        let old = record("alice@h1", "old");
        let recent = record("alice@h1", "recent");
        let active = record("alice@h1", "active");
        for job in [&old, &recent, &active] {
            store.insert(job).unwrap();
        }
        cancel(&store, old.id, now - SignedDuration::from_hours(48));
        cancel(&store, recent.id, now);

        let cutoff = now - SignedDuration::from_hours(24);
        assert_eq!(store.purge_finished(cutoff).unwrap(), 1);
        assert_eq!(store.get(old.id).unwrap(), None);
        let all = JobFilter {
            owner: Some(old.owner.clone()),
            ..JobFilter::default()
        };
        assert_eq!(ids(&store.list(&all).unwrap()), [active.id, recent.id]);
        assert_eq!(store.purge_finished(cutoff).unwrap(), 0);
    }

    #[test]
    fn records_of_an_earlier_version_are_skipped_and_purged() {
        let (_dir, store) = open();
        let now = Timestamp::now();
        let old = record("alice@h1", "old");
        let current = record("alice@h1", "current");
        store.insert(&old).unwrap();
        store.insert(&current).unwrap();
        cancel(&store, old.id, now - SignedDuration::from_hours(48));
        // Give the old record a spec that this version cannot decode.
        let txn = store.db.begin_write().unwrap();
        {
            let mut jobs = txn.open_table(JOBS).unwrap();
            let mut value: serde_json::Value =
                serde_json::from_slice(jobs.get(key(old.id)).unwrap().unwrap().value()).unwrap();
            value["spec"] = serde_json::json!({"kind": "retired", "text": "old"});
            let bytes = serde_json::to_vec(&value).unwrap();
            jobs.insert(key(old.id), bytes.as_slice()).unwrap();
        }
        txn.commit().unwrap();

        let all = JobFilter {
            owner: Some(old.owner.clone()),
            ..JobFilter::default()
        };
        assert_eq!(ids(&store.list(&all).unwrap()), [current.id]);
        assert_eq!(
            ids(&store.list(&JobFilter::default()).unwrap()),
            [current.id]
        );
        assert_eq!(store.get(old.id).unwrap_err().code, ErrorCode::Unsupported);
        assert_eq!(
            store
                .purge_finished(now - SignedDuration::from_hours(24))
                .unwrap(),
            1
        );
        assert_eq!(store.get(old.id).unwrap(), None);
    }

    #[test]
    fn state_survives_reopening() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("jobs.redb");
        let job = record("alice@h1", "Close the valve.");
        {
            let store = RedbJobStore::open(&path).unwrap();
            store.insert(&job).unwrap();
            store
                .set_model_ids(JobKind::Ste, &["dictionary:abc".to_owned()])
                .unwrap();
        }
        let store = RedbJobStore::open(&path).unwrap();
        assert_eq!(store.active().unwrap(), [job]);
        assert_eq!(
            store.model_ids(JobKind::Ste).unwrap(),
            Some(vec!["dictionary:abc".to_owned()])
        );
        assert_eq!(store.model_ids(JobKind::Review).unwrap(), None);
    }
}
