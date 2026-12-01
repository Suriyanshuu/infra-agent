use crate::model::*;
use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension, params};
use std::{path::Path, sync::Mutex};

pub struct Store {
    connection: Mutex<Connection>,
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let db = Connection::open(path)?;
        db.busy_timeout(std::time::Duration::from_secs(5))?;
        db.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL; PRAGMA foreign_keys=ON;
            CREATE TABLE IF NOT EXISTS capacity_history (resource_key TEXT PRIMARY KEY, signature TEXT NOT NULL, changed_at INTEGER);
            CREATE TABLE IF NOT EXISTS config (id INTEGER PRIMARY KEY CHECK(id=1), body TEXT NOT NULL);
            CREATE TABLE IF NOT EXISTS reports (id TEXT PRIMARY KEY, created_at INTEGER NOT NULL, body TEXT NOT NULL);
            CREATE INDEX IF NOT EXISTS report_time ON reports(created_at DESC);
            CREATE TABLE IF NOT EXISTS resource_details (report_id TEXT NOT NULL REFERENCES reports(id) ON DELETE CASCADE, resource_index INTEGER NOT NULL, body TEXT NOT NULL, PRIMARY KEY(report_id,resource_index));
            CREATE TABLE IF NOT EXISTS jobs (id TEXT PRIMARY KEY, started_at INTEGER NOT NULL, status TEXT NOT NULL, body TEXT NOT NULL);
            CREATE TABLE IF NOT EXISTS pending_analysis (id INTEGER PRIMARY KEY CHECK(id=1), generation INTEGER NOT NULL, due_at INTEGER NOT NULL);
            CREATE TABLE IF NOT EXISTS audit (id INTEGER PRIMARY KEY, created_at INTEGER NOT NULL, actor TEXT NOT NULL, action TEXT NOT NULL);")?;
        let store = Self {
            connection: Mutex::new(db),
        };
        for mut job in store.jobs()? {
            if job.status == "running" || job.status == "queued" {
                job.status = "failed".into();
                job.finished_at = Some(now());
                job.error = Some(
                    "Application restarted before the job completed; rerun the analysis".into(),
                );
                store.save_job(&job)?;
            }
        }
        Ok(store)
    }
    fn lock(&self) -> Result<std::sync::MutexGuard<'_, Connection>> {
        self.connection
            .lock()
            .map_err(|_| anyhow::anyhow!("Database lock poisoned"))
    }
    pub fn config(&self) -> Result<Option<Config>> {
        let text: Option<String> = self
            .lock()?
            .query_row("SELECT body FROM config WHERE id=1", [], |r| r.get(0))
            .optional()?;
        text.map(|t| serde_json::from_str(&t).context("Stored configuration is invalid"))
            .transpose()
    }
    pub fn save_config(&self, config: &Config, actor: &str) -> Result<()> {
        let mut db = self.lock()?;
        let tx = db.transaction()?;
        tx.execute("INSERT INTO config(id,body) VALUES(1,?1) ON CONFLICT(id) DO UPDATE SET body=excluded.body",[serde_json::to_string(config)?])?;
        tx.execute(
            "INSERT INTO audit(created_at,actor,action) VALUES(?1,?2,'configuration.updated')",
            params![now(), actor],
        )?;
        tx.execute("INSERT INTO pending_analysis(id,generation,due_at) VALUES(1,1,?1) ON CONFLICT(id) DO UPDATE SET generation=generation+1,due_at=excluded.due_at", [now()+120])?;
        tx.commit()?;
        Ok(())
    }
    pub fn pending_analysis(&self) -> Result<Option<(i64, i64)>> {
        Ok(self
            .lock()?
            .query_row(
                "SELECT generation,due_at FROM pending_analysis WHERE id=1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?)
    }
    pub fn acknowledge_analysis(&self, generation: i64) -> Result<()> {
        self.lock()?.execute(
            "DELETE FROM pending_analysis WHERE id=1 AND generation=?1",
            [generation],
        )?;
        Ok(())
    }
    pub fn save_report(&self, report: &Report, retention_days: u32) -> Result<()> {
        let mut summary = report.clone();
        for resource in &mut summary.resources {
            for filesystem in &mut resource.filesystems {
                if let Some(evidence) = &mut filesystem.evidence {
                    evidence.points.clear();
                }
                if let Some(forecast) = &mut filesystem.forecast {
                    for signal in &mut forecast.forecasts {
                        signal.points.clear();
                    }
                }
            }
            if let Some(forecast) = &mut resource.forecast {
                for signal in &mut forecast.forecasts {
                    signal.points.clear();
                }
            }
            for evidence in &mut resource.evidence {
                evidence.points = vec![];
            }
        }
        let body = serde_json::to_string(&summary)?;
        let mut db = self.lock()?;
        let tx = db.transaction()?;
        tx.execute(
            "INSERT INTO reports(id,created_at,body) VALUES(?1,?2,?3)",
            params![report.id, report.created_at, body],
        )?;
        let mut bytes = body.len();
        for (index, resource) in report.resources.iter().enumerate() {
            let detail = serde_json::to_string(resource)?;
            bytes += detail.len();
            // ponytail: 64 MiB snapshots fit the single-host memory budget; stream artifacts for larger fleets.
            anyhow::ensure!(
                bytes <= 64 * 1024 * 1024,
                "Report exceeds the 64 MiB snapshot budget; reduce fleet/query scope before rerunning"
            );
            tx.execute(
                "INSERT INTO resource_details(report_id,resource_index,body) VALUES(?1,?2,?3)",
                params![report.id, index as i64, detail],
            )?;
        }
        tx.execute(
            "DELETE FROM reports WHERE created_at < ?1",
            [now() - retention_days as i64 * 86400],
        )?;
        tx.commit()?;
        Ok(())
    }
    /// Persist observed denominator changes independently of report retention.
    /// Unknown earlier changes cannot be reconstructed; reports expose this limitation.
    pub fn capacity_boundary(&self, resource: &Resource, end: i64) -> Result<Option<i64>> {
        let keys = [
            "vcpus",
            "memory_bytes",
            "cpu_limit",
            "memory_limit_bytes",
            "capacity_bytes",
            "size_gib",
            "allocated_storage_gib",
            "network_gbps",
            "ebs_mbps",
            "iops",
            "throughput_mibps",
            "throughput_mode",
            "provisioned_mibps",
        ];
        let signature_for = |r: &Resource| -> Result<String> {
            let mut value = serde_json::json!({"kind": r.kind});
            for key in keys {
                value[key] = r.properties[key].clone();
            }
            Ok(serde_json::to_string(&value)?)
        };
        let signature = signature_for(resource)?;
        let db = self.lock()?;
        let old: Option<(String, Option<i64>)> = db
            .query_row(
                "SELECT signature,changed_at FROM capacity_history WHERE resource_key=?1",
                [resource.key()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let old = match old {
            Some(old) => Some(old),
            None => {
                let body: Option<String> = db
                    .query_row(
                        "SELECT body FROM reports ORDER BY created_at DESC,rowid DESC LIMIT 1",
                        [],
                        |row| row.get(0),
                    )
                    .optional()?;
                let previous = body
                    .map(|body| serde_json::from_str::<Report>(&body))
                    .transpose()?;
                previous
                    .and_then(|report| {
                        report
                            .resources
                            .into_iter()
                            .find(|r| r.resource.key() == resource.key())
                    })
                    .map(|r| {
                        Ok::<_, anyhow::Error>((
                            signature_for(&r.resource)?,
                            r.resource.properties["capacity_changed_at"].as_i64(),
                        ))
                    })
                    .transpose()?
            }
        };
        let observed = match old {
            Some((previous, _))
                if {
                    let old: serde_json::Value = serde_json::from_str(&previous)?;
                    let new: serde_json::Value = serde_json::from_str(&signature)?;
                    old["kind"] != new["kind"] || keys.iter().any(|key| old[*key] != new[*key])
                } =>
            {
                Some(end)
            }
            Some((_, changed)) => changed,
            None => None,
        };
        let explicit = resource
            .properties
            .get("capacity_changed_at")
            .map(|v| {
                v.as_i64()
                    .filter(|t| *t >= 0 && *t <= end)
                    .context("Capacity change timestamp must be an integer within recorded history")
            })
            .transpose()?;
        let changed = observed.into_iter().chain(explicit).max();
        db.execute("INSERT INTO capacity_history(resource_key,signature,changed_at) VALUES(?1,?2,?3) ON CONFLICT(resource_key) DO UPDATE SET signature=excluded.signature,changed_at=excluded.changed_at", params![resource.key(),signature,changed])?;
        Ok(changed)
    }
    pub fn resource_detail(&self, id: &str, index: usize) -> Result<Option<ResourceAnalysis>> {
        let text: Option<String> = self
            .lock()?
            .query_row(
                "SELECT body FROM resource_details WHERE report_id=?1 AND resource_index=?2",
                params![id, index as i64],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(text) = text {
            Ok(Some(serde_json::from_str(&text)?))
        } else {
            Ok(self
                .report(id)?
                .and_then(|r| r.resources.into_iter().nth(index)))
        }
    }
    pub fn full_report(&self, id: &str) -> Result<Option<Report>> {
        let Some(mut report) = self.report(id)? else {
            return Ok(None);
        };
        for index in 0..report.resources.len() {
            if let Some(detail) = self.resource_detail(id, index)? {
                report.resources[index] = detail;
            }
        }
        Ok(Some(report))
    }
    pub fn report(&self, id: &str) -> Result<Option<Report>> {
        let text: Option<String> = self
            .lock()?
            .query_row("SELECT body FROM reports WHERE id=?1", [id], |r| r.get(0))
            .optional()?;
        text.map(|s| serde_json::from_str(&s).context("Invalid stored report"))
            .transpose()
    }
    pub fn latest(&self) -> Result<Option<Report>> {
        let id: Option<String> = self
            .lock()?
            .query_row(
                "SELECT id FROM reports ORDER BY created_at DESC,rowid DESC LIMIT 1",
                [],
                |r| r.get(0),
            )
            .optional()?;
        id.map(|id| self.report(&id))
            .transpose()
            .map(Option::flatten)
    }
    pub fn reports(&self) -> Result<Vec<serde_json::Value>> {
        let db = self.lock()?;
        let mut stmt =
            db.prepare("SELECT body FROM reports ORDER BY created_at DESC,rowid DESC LIMIT 100")?;
        let mut summaries = vec![];
        for item in stmt.query_map([], |r| r.get::<_, String>(0))? {
            let report: Report = serde_json::from_str(&item?)?;
            summaries.push(serde_json::json!({"id":report.id,"created_at":report.created_at,"rule_version":report.rule_version,
                "synthetic":report.synthetic,"resources":report.resources.len(),"issues":report.issues.len(),
                "findings":report.resources.iter().map(|r| r.findings.len()).sum::<usize>(),
                "recommendations":report.resources.iter().flat_map(|r| &r.findings).filter(|f| f.recommendation.is_some()).count()}));
        }
        Ok(summaries)
    }
    pub fn save_job(&self, job: &Job) -> Result<()> {
        self.lock()?.execute("INSERT INTO jobs(id,started_at,status,body) VALUES(?1,?2,?3,?4) ON CONFLICT(id) DO UPDATE SET status=excluded.status,body=excluded.body",
            params![job.id,job.started_at,job.status,serde_json::to_string(job)?])?;
        Ok(())
    }
    pub fn jobs(&self) -> Result<Vec<Job>> {
        let db = self.lock()?;
        let mut stmt =
            db.prepare("SELECT body FROM jobs ORDER BY started_at DESC,rowid DESC LIMIT 100")?;
        let mut result = vec![];
        for row in stmt.query_map([], |r| r.get::<_, String>(0))? {
            result.push(serde_json::from_str(&row?)?);
        }
        Ok(result)
    }
    pub fn audit(&self, actor: &str, action: &str) -> Result<()> {
        self.lock()?.execute(
            "INSERT INTO audit(created_at,actor,action) VALUES(?1,?2,?3)",
            params![now(), actor, action],
        )?;
        Ok(())
    }
    pub fn backup(&self, target: &Path) -> Result<()> {
        let db = self.lock()?;
        let mut copy = Connection::open(target)?;
        let backup = rusqlite::backup::Backup::new(&db, &mut copy)?;
        backup.run_to_completion(100, std::time::Duration::from_millis(5), None)?;
        Ok(())
    }
    pub fn verify(path: &Path) -> Result<()> {
        let db = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let status: String = db.query_row("PRAGMA integrity_check", [], |row| row.get(0))?;
        anyhow::ensure!(status == "ok", "Backup integrity check failed: {status}");
        for table in ["config", "reports", "jobs", "audit"] {
            let count: i64 = db.query_row(
                "SELECT count(*) FROM sqlite_master WHERE type='table' AND name=?1",
                [table],
                |row| row.get(0),
            )?;
            anyhow::ensure!(count == 1, "Backup is missing application table {table}");
        }
        let body: String = db
            .query_row("SELECT body FROM config WHERE id=1", [], |row| row.get(0))
            .context("Backup has no saved application configuration")?;
        serde_json::from_str::<Config>(&body)
            .context("Backup configuration cannot be decoded")?
            .validate()?;
        let violations: i64 =
            db.query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |row| {
                row.get(0)
            })?;
        anyhow::ensure!(violations == 0, "Backup contains broken report references");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn backup_verification_rejects_an_empty_database_and_invalid_configuration() {
        let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("state.sqlite");
        Connection::open(&path).unwrap();
        assert!(Store::verify(&path).is_err());
        let store = Store::open(&path).unwrap();
        store.save_config(&Config::default(), "test").unwrap();
        Store::verify(&path).unwrap();
        store
            .lock()
            .unwrap()
            .execute("UPDATE config SET body='{}not-json'", [])
            .unwrap();
        assert!(Store::verify(&path).is_err());
        drop(store);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn capacity_boundary_survives_restart_and_old_reports_remain_readable() {
        let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let db = Store::open(&root.join("state.sqlite")).unwrap();
        let mut resource = Resource {
            id: "i-test".into(),
            name: "test".into(),
            service: "EC2".into(),
            account: "test".into(),
            region: "us-east-1".into(),
            kind: "m7i.large".into(),
            properties: serde_json::json!({"vcpus":2,"memory_bytes":8000}),
        };
        assert_eq!(db.capacity_boundary(&resource, 100).unwrap(), None);
        assert_eq!(db.capacity_boundary(&resource, 200).unwrap(), None);
        resource.properties["vcpus"] = serde_json::json!(4);
        assert_eq!(db.capacity_boundary(&resource, 300).unwrap(), Some(300));
        drop(db);
        let db = Store::open(&root.join("state.sqlite")).unwrap();
        assert_eq!(db.capacity_boundary(&resource, 400).unwrap(), Some(300));
        resource.properties["capacity_changed_at"] = serde_json::json!(350);
        assert_eq!(db.capacity_boundary(&resource, 400).unwrap(), Some(350));
        resource.properties["capacity_changed_at"] = serde_json::json!(200);
        assert_eq!(db.capacity_boundary(&resource, 400).unwrap(), Some(350));
        resource.properties["capacity_changed_at"] = serde_json::json!(500);
        assert!(db.capacity_boundary(&resource, 400).is_err());
        resource
            .properties
            .as_object_mut()
            .unwrap()
            .remove("capacity_changed_at");
        let snapshot = crate::analysis::analyze(resource.clone(), vec![], &Config::default(), 400);
        let report = Report {
            id: "prior-feature".into(),
            created_at: now(),
            window_start: 0,
            rule_version: "old".into(),
            configuration: serde_json::json!({}),
            resources: vec![snapshot],
            issues: vec![],
            synthetic: false,
        };
        db.save_report(&report, 90).unwrap();
        db.lock()
            .unwrap()
            .execute("DELETE FROM capacity_history", [])
            .unwrap();
        resource.properties["memory_bytes"] = serde_json::json!(16000);
        assert_eq!(db.capacity_boundary(&resource, 500).unwrap(), Some(500));
        let old = crate::analysis::analyze(resource, vec![], &Config::default(), 400);
        let mut value = serde_json::to_value(old).unwrap();
        value.as_object_mut().unwrap().remove("forecast");
        assert!(
            serde_json::from_value::<ResourceAnalysis>(value)
                .unwrap()
                .forecast
                .is_none()
        );
        drop(db);
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn backup_preserves_config_and_marks_interrupted_jobs() {
        let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        std::fs::create_dir_all(&root).unwrap();
        let db = Store::open(&root.join("state.sqlite")).unwrap();
        db.save_config(&Config::default(), "test").unwrap();
        db.save_job(&Job {
            id: "interrupted".into(),
            status: "running".into(),
            started_at: now(),
            finished_at: None,
            completed_resources: 0,
            total_resources: 0,
            report_id: None,
            error: None,
        })
        .unwrap();
        let first = db.pending_analysis().unwrap().unwrap();
        db.save_config(&Config::default(), "second update").unwrap();
        let second = db.pending_analysis().unwrap().unwrap();
        assert!(second.0 > first.0);
        db.acknowledge_analysis(first.0).unwrap();
        assert_eq!(db.pending_analysis().unwrap(), Some(second));
        db.backup(&root.join("backup.sqlite")).unwrap();
        Store::verify(&root.join("backup.sqlite")).unwrap();
        let restored = Store::open(&root.join("backup.sqlite")).unwrap();
        assert!(restored.config().unwrap().is_some());
        assert_eq!(restored.pending_analysis().unwrap(), Some(second));
        restored.acknowledge_analysis(second.0).unwrap();
        assert_eq!(restored.pending_analysis().unwrap(), None);
        assert_eq!(restored.jobs().unwrap()[0].status, "failed");
        drop(restored);
        drop(db);
        std::fs::remove_dir_all(root).unwrap();
    }
}
