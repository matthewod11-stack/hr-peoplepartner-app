// People Partner - Bulk Import Module
// Direct database inserts for test data with predefined IDs

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::db::DbPool;

#[derive(Error, Debug, Serialize)]
pub enum ImportError {
    #[error("Database error: {0}")]
    Database(String),
    #[error("Validation error: {0}")]
    Validation(String),
}

impl From<sqlx::Error> for ImportError {
    fn from(err: sqlx::Error) -> Self {
        ImportError::Database(err.to_string())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BulkImportResult {
    pub inserted: usize,
    pub errors: Vec<String>,
    #[serde(default)]
    pub warnings: Vec<String>,
}

// ============================================================================
// Import Types (with explicit IDs)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImportEmployee {
    pub id: String,
    pub email: String,
    pub full_name: String,
    pub department: Option<String>,
    pub job_title: Option<String>,
    pub manager_id: Option<String>,
    pub hire_date: Option<String>,
    pub work_state: Option<String>,
    pub status: Option<String>,
    pub date_of_birth: Option<String>,
    pub gender: Option<String>,
    pub ethnicity: Option<String>,
    pub termination_date: Option<String>,
    pub termination_reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImportReviewCycle {
    pub id: String,
    pub name: String,
    pub cycle_type: String,
    pub start_date: String,
    pub end_date: String,
    pub status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImportRating {
    pub id: String,
    pub employee_id: String,
    pub review_cycle_id: String,
    pub reviewer_id: Option<String>,
    pub overall_rating: f64,
    pub goals_rating: Option<f64>,
    pub competency_rating: Option<f64>,
    pub submitted_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImportReview {
    pub id: String,
    pub employee_id: String,
    pub review_cycle_id: String,
    pub reviewer_id: Option<String>,
    pub strengths: Option<String>,
    pub areas_for_improvement: Option<String>,
    pub accomplishments: Option<String>,
    pub manager_comments: Option<String>,
    pub submitted_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImportEnps {
    pub id: String,
    pub employee_id: String,
    pub survey_date: String,
    pub survey_name: String,
    pub score: i32,
    pub feedback_text: Option<String>,
    pub submitted_at: Option<String>,
}

// ============================================================================
// Bulk Import Functions
// ============================================================================

/// Remove the bundled sample company and nothing else.
///
/// Real records must survive this: it runs from onboarding (first load and
/// Retry) and from the test-data importer, on databases that can hold real
/// employees next to the sample ones.
///
/// - Sample employees go, and their ratings, reviews, eNPS responses,
///   highlights and summaries go with them (ON DELETE CASCADE). A row counts as
///   sample only while it is marked and still has its bundled @acmecorp.com
///   address, so a sample row the user turned into a real person is kept.
/// - A real employee who reported to a sample employee stays, with the manager
///   cleared. `manager_id` has no foreign key, so nothing else would clear it.
/// - A sample review cycle goes only when nothing is attached to it any more.
///   Deleting one that a real employee's rating or review uses would cascade to
///   that real record.
///
/// One transaction, so an interrupted run leaves the database untouched.
pub async fn clear_sample_data(pool: &DbPool) -> Result<(), ImportError> {
    let mut tx = pool.begin().await?;
    sqlx::query(
        r#"
        UPDATE employees SET manager_id = NULL
        WHERE NOT (is_sample = 1 AND email LIKE '%@acmecorp.com')
          AND manager_id IN (
              SELECT id FROM employees
              WHERE is_sample = 1 AND email LIKE '%@acmecorp.com'
          )
        "#,
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query("DELETE FROM employees WHERE is_sample = 1 AND email LIKE '%@acmecorp.com'")
        .execute(&mut *tx)
        .await?;
    // Runs after the employee delete: whatever is still attached is real.
    sqlx::query(
        r#"
        DELETE FROM review_cycles
        WHERE is_sample = 1
          AND NOT EXISTS (SELECT 1 FROM performance_ratings WHERE review_cycle_id = review_cycles.id)
          AND NOT EXISTS (SELECT 1 FROM performance_reviews WHERE review_cycle_id = review_cycles.id)
          AND NOT EXISTS (SELECT 1 FROM review_highlights WHERE review_cycle_id = review_cycles.id)
        "#,
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

/// Import review cycles with predefined IDs.
///
/// All-or-nothing: any per-row failure rolls the whole batch back. Previous
/// behavior persisted the rows that succeeded before the first failure,
/// leaving the DB in a partial state that complicated re-imports.
///
/// A row that is already there is skipped, never overwritten: `clear_sample_data`
/// keeps sample rows that real records depend on, and loading the sample company
/// again must work around them. The other loaders below do the same.
pub async fn import_review_cycles(
    pool: &DbPool,
    cycles: Vec<ImportReviewCycle>,
) -> Result<BulkImportResult, ImportError> {
    let mut tx = pool.begin().await?;
    let mut inserted = 0;
    let mut errors = Vec::new();

    for cycle in cycles {
        let result = sqlx::query(
            r#"
            INSERT INTO review_cycles (id, name, cycle_type, start_date, end_date, status, is_sample)
            VALUES (?, ?, ?, ?, ?, ?, 1)
            ON CONFLICT(id) DO NOTHING
            "#,
        )
        .bind(&cycle.id)
        .bind(&cycle.name)
        .bind(&cycle.cycle_type)
        .bind(&cycle.start_date)
        .bind(&cycle.end_date)
        .bind(&cycle.status)
        .execute(&mut *tx)
        .await;

        match result {
            Ok(done) => inserted += done.rows_affected() as usize,
            Err(e) => {
                errors.push(format!("{}: {}", cycle.id, e));
                // Drop tx without commit → automatic rollback. Returning
                // inserted: 0 reflects the post-rollback DB state honestly.
                return Ok(BulkImportResult { inserted: 0, errors, warnings: Vec::new() });
            }
        }
    }

    tx.commit().await?;
    Ok(BulkImportResult { inserted, errors, warnings: Vec::new() })
}

/// Import employees with predefined IDs (preserves foreign key references).
///
/// All-or-nothing transactional. See `import_review_cycles` for rationale.
pub async fn import_employees_bulk(
    pool: &DbPool,
    employees: Vec<ImportEmployee>,
) -> Result<BulkImportResult, ImportError> {
    let mut tx = pool.begin().await?;
    let mut inserted = 0;
    let mut errors = Vec::new();

    for emp in employees {
        let status = emp.status.unwrap_or_else(|| "active".to_string());

        // is_sample = 1: this path only carries bundled sample / test data
        // (onboarding auto-load, dev test-data import). Real user data goes
        // through `import_employees` / `create_employee`, which enforce the
        // trial limit; sample rows are exempt from that limit (#106).
        let result = sqlx::query(
            r#"
            INSERT INTO employees (
                id, email, full_name, department, job_title, manager_id,
                hire_date, work_state, status, date_of_birth, gender, ethnicity,
                termination_date, termination_reason, is_sample
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 1)
            ON CONFLICT(id) DO NOTHING
            "#,
        )
        .bind(&emp.id)
        .bind(&emp.email)
        .bind(&emp.full_name)
        .bind(&emp.department)
        .bind(&emp.job_title)
        .bind(&emp.manager_id)
        .bind(&emp.hire_date)
        .bind(&emp.work_state)
        .bind(&status)
        .bind(&emp.date_of_birth)
        .bind(&emp.gender)
        .bind(&emp.ethnicity)
        .bind(&emp.termination_date)
        .bind(&emp.termination_reason)
        .execute(&mut *tx)
        .await;

        match result {
            Ok(done) => inserted += done.rows_affected() as usize,
            Err(e) => {
                errors.push(format!("{}: {}", emp.id, e));
                return Ok(BulkImportResult { inserted: 0, errors, warnings: Vec::new() });
            }
        }
    }

    tx.commit().await?;
    Ok(BulkImportResult { inserted, errors, warnings: Vec::new() })
}

/// Import performance ratings with predefined IDs.
///
/// All-or-nothing transactional. See `import_review_cycles` for rationale.
pub async fn import_ratings_bulk(
    pool: &DbPool,
    ratings: Vec<ImportRating>,
) -> Result<BulkImportResult, ImportError> {
    let mut tx = pool.begin().await?;
    let mut inserted = 0;
    let mut errors = Vec::new();

    for rating in ratings {
        let result = sqlx::query(
            r#"
            INSERT INTO performance_ratings (
                id, employee_id, review_cycle_id, reviewer_id,
                overall_rating, goals_rating, competencies_rating, rating_date
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?)
            ON CONFLICT DO NOTHING
            "#,
        )
        .bind(&rating.id)
        .bind(&rating.employee_id)
        .bind(&rating.review_cycle_id)
        .bind(&rating.reviewer_id)
        .bind(rating.overall_rating)
        .bind(rating.goals_rating)
        .bind(rating.competency_rating)
        .bind(&rating.submitted_at)
        .execute(&mut *tx)
        .await;

        match result {
            Ok(done) => inserted += done.rows_affected() as usize,
            Err(e) => {
                errors.push(format!("{}: {}", rating.id, e));
                return Ok(BulkImportResult { inserted: 0, errors, warnings: Vec::new() });
            }
        }
    }

    tx.commit().await?;
    Ok(BulkImportResult { inserted, errors, warnings: Vec::new() })
}

/// Import performance reviews with predefined IDs.
///
/// All-or-nothing transactional for the INSERTs. The post-commit auto-extract
/// step (highlights + summaries) intentionally runs *after* commit so the
/// highlights pipeline reads from a stable, persisted view of the new rows.
/// Auto-extract failures are surfaced as warnings, not errors — the import
/// itself has already succeeded.
pub async fn import_reviews_bulk(
    pool: &DbPool,
    reviews: Vec<ImportReview>,
) -> Result<BulkImportResult, ImportError> {
    let mut tx = pool.begin().await?;
    let mut inserted = 0;
    let mut errors = Vec::new();

    // Track inserted reviews (review_id, employee_id) and affected employees
    // for auto-extraction. The employee_id is retained per review so sample-
    // flagged data can be excluded from extraction below (#118).
    let mut inserted_reviews: Vec<(String, String)> = Vec::new();
    let mut affected_employee_ids: HashSet<String> = HashSet::new();

    for review in reviews {
        let result = sqlx::query(
            r#"
            INSERT INTO performance_reviews (
                id, employee_id, review_cycle_id, reviewer_id,
                strengths, areas_for_improvement, accomplishments, manager_comments, review_date
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)
            ON CONFLICT DO NOTHING
            "#,
        )
        .bind(&review.id)
        .bind(&review.employee_id)
        .bind(&review.review_cycle_id)
        .bind(&review.reviewer_id)
        .bind(&review.strengths)
        .bind(&review.areas_for_improvement)
        .bind(&review.accomplishments)
        .bind(&review.manager_comments)
        .bind(&review.submitted_at)
        .execute(&mut *tx)
        .await;

        match result {
            Ok(done) if done.rows_affected() == 0 => {}
            Ok(_) => {
                inserted += 1;
                inserted_reviews.push((review.id.clone(), review.employee_id.clone()));
                affected_employee_ids.insert(review.employee_id.clone());
            }
            Err(e) => {
                errors.push(format!("{}: {}", review.id, e));
                // Drop tx → rollback. Skip auto-extract entirely.
                return Ok(BulkImportResult { inserted: 0, errors, warnings: Vec::new() });
            }
        }
    }

    tx.commit().await?;

    // Auto-trigger: Extract highlights and regenerate summaries after import.
    // Runs inline so failures are surfaced as warnings in the result.
    //
    // #118: sample-flagged data (is_sample = 1) is excluded from extraction.
    // Auto-extracting the bundled 100-employee sample dataset fires ~261
    // sequential LLM calls — silently burning real API credits and freezing
    // onboarding at 75% for 15-20 min whenever a provider key is present in the
    // keychain. Sample insights aren't worth real tokens; the demo works
    // without them.
    let mut warnings = Vec::new();
    if !inserted_reviews.is_empty() {
        let review_ids = reviews_eligible_for_extraction(pool, &inserted_reviews).await;
        let sample_ids = fetch_sample_employee_ids(pool).await;
        let employee_ids: Vec<String> = affected_employee_ids
            .into_iter()
            .filter(|emp_id| !sample_ids.contains(emp_id))
            .collect();

        // Batch extract with rate limiting (100ms between API calls)
        if !review_ids.is_empty() {
            if let Err(e) = crate::highlights::extract_highlights_batch(pool, review_ids).await {
                let msg = format!("[Auto-extract batch] Failed: {}", e);
                log::warn!("{}", msg);
                warnings.push(msg);
            }
        }
        // Regenerate summaries for all affected non-sample employees
        for emp_id in &employee_ids {
            if let Err(e) = crate::highlights::generate_employee_summary(pool, emp_id).await {
                let msg = format!("[Auto-summary] Failed for employee {}: {}", emp_id, e);
                log::warn!("{}", msg);
                warnings.push(msg);
            }
        }
    }

    Ok(BulkImportResult { inserted, errors, warnings })
}

/// IDs of all sample-flagged employees (is_sample = 1) — bundled sample /
/// onboarding data (#106, migration 014).
///
/// On query failure this returns an empty set, so auto-extraction falls back to
/// its prior behavior (extract everything) rather than silently dropping real
/// users' reviews — a fail-open choice consistent with "extraction failures are
/// warnings, not errors".
async fn fetch_sample_employee_ids(pool: &DbPool) -> HashSet<String> {
    let ids: Vec<String> = sqlx::query_scalar("SELECT id FROM employees WHERE is_sample = 1")
        .fetch_all(pool)
        .await
        .unwrap_or_default();
    ids.into_iter().collect()
}

/// #118: of the freshly-inserted `(review_id, employee_id)` pairs, return only
/// the review IDs whose employee is NOT sample-flagged — i.e. the reviews
/// eligible for token-spending highlight auto-extraction.
async fn reviews_eligible_for_extraction(
    pool: &DbPool,
    inserted_reviews: &[(String, String)],
) -> Vec<String> {
    let sample_ids = fetch_sample_employee_ids(pool).await;
    inserted_reviews
        .iter()
        .filter(|(_, emp_id)| !sample_ids.contains(emp_id))
        .map(|(review_id, _)| review_id.clone())
        .collect()
}

/// Import eNPS responses with predefined IDs.
///
/// All-or-nothing transactional. See `import_review_cycles` for rationale.
pub async fn import_enps_bulk(
    pool: &DbPool,
    responses: Vec<ImportEnps>,
) -> Result<BulkImportResult, ImportError> {
    let mut tx = pool.begin().await?;
    let mut inserted = 0;
    let mut errors = Vec::new();

    for enps in responses {
        let result = sqlx::query(
            r#"
            INSERT INTO enps_responses (
                id, employee_id, survey_date, survey_name, score, feedback_text
            ) VALUES (?, ?, ?, ?, ?, ?)
            ON CONFLICT(id) DO NOTHING
            "#,
        )
        .bind(&enps.id)
        .bind(&enps.employee_id)
        .bind(&enps.survey_date)
        .bind(&enps.survey_name)
        .bind(enps.score)
        .bind(&enps.feedback_text)
        .execute(&mut *tx)
        .await;

        match result {
            Ok(done) => inserted += done.rows_affected() as usize,
            Err(e) => {
                errors.push(format!("{}: {}", enps.id, e));
                return Ok(BulkImportResult { inserted: 0, errors, warnings: Vec::new() });
            }
        }
    }

    tx.commit().await?;
    Ok(BulkImportResult { inserted, errors, warnings: Vec::new() })
}

// ============================================================================
// Verification Queries
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IntegrityCheckResult {
    pub check_name: String,
    pub passed: bool,
    pub expected: i64,
    pub actual: i64,
    pub details: Option<String>,
}

/// Verify relational integrity of imported data
pub async fn verify_integrity(pool: &DbPool) -> Result<Vec<IntegrityCheckResult>, ImportError> {
    let mut results = Vec::new();

    // Check 1: Sample employee count (real employees may sit alongside)
    let emp_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM employees WHERE is_sample = 1")
        .fetch_one(pool)
        .await?;
    results.push(IntegrityCheckResult {
        check_name: "Sample employee count".to_string(),
        passed: emp_count == 100,
        expected: 100,
        actual: emp_count,
        details: None,
    });

    // Check 2: Sample review cycle count
    let cycle_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM review_cycles WHERE is_sample = 1")
        .fetch_one(pool)
        .await?;
    results.push(IntegrityCheckResult {
        check_name: "Sample review cycle count".to_string(),
        passed: cycle_count == 3,
        expected: 3,
        actual: cycle_count,
        details: None,
    });

    // Check 3: All rating employee_ids exist in employees
    let orphan_rating_emps: i64 = sqlx::query_scalar(
        r#"
        SELECT COUNT(*) FROM performance_ratings pr
        WHERE NOT EXISTS (SELECT 1 FROM employees e WHERE e.id = pr.employee_id)
        "#
    )
    .fetch_one(pool)
    .await?;
    results.push(IntegrityCheckResult {
        check_name: "Rating employee_id integrity".to_string(),
        passed: orphan_rating_emps == 0,
        expected: 0,
        actual: orphan_rating_emps,
        details: Some("Orphan ratings with missing employee_id".to_string()),
    });

    // Check 4: All rating reviewer_ids exist in employees
    let orphan_rating_reviewers: i64 = sqlx::query_scalar(
        r#"
        SELECT COUNT(*) FROM performance_ratings pr
        WHERE pr.reviewer_id IS NOT NULL
          AND NOT EXISTS (SELECT 1 FROM employees e WHERE e.id = pr.reviewer_id)
        "#
    )
    .fetch_one(pool)
    .await?;
    results.push(IntegrityCheckResult {
        check_name: "Rating reviewer_id integrity".to_string(),
        passed: orphan_rating_reviewers == 0,
        expected: 0,
        actual: orphan_rating_reviewers,
        details: Some("Orphan ratings with missing reviewer_id".to_string()),
    });

    // Check 5: All rating review_cycle_ids exist in review_cycles
    let orphan_rating_cycles: i64 = sqlx::query_scalar(
        r#"
        SELECT COUNT(*) FROM performance_ratings pr
        WHERE NOT EXISTS (SELECT 1 FROM review_cycles rc WHERE rc.id = pr.review_cycle_id)
        "#
    )
    .fetch_one(pool)
    .await?;
    results.push(IntegrityCheckResult {
        check_name: "Rating review_cycle_id integrity".to_string(),
        passed: orphan_rating_cycles == 0,
        expected: 0,
        actual: orphan_rating_cycles,
        details: Some("Orphan ratings with missing review_cycle_id".to_string()),
    });

    // Check 6: All review employee_ids exist in employees
    let orphan_review_emps: i64 = sqlx::query_scalar(
        r#"
        SELECT COUNT(*) FROM performance_reviews pr
        WHERE NOT EXISTS (SELECT 1 FROM employees e WHERE e.id = pr.employee_id)
        "#
    )
    .fetch_one(pool)
    .await?;
    results.push(IntegrityCheckResult {
        check_name: "Review employee_id integrity".to_string(),
        passed: orphan_review_emps == 0,
        expected: 0,
        actual: orphan_review_emps,
        details: Some("Orphan reviews with missing employee_id".to_string()),
    });

    // Check 7: All eNPS employee_ids exist in employees
    let orphan_enps: i64 = sqlx::query_scalar(
        r#"
        SELECT COUNT(*) FROM enps_responses er
        WHERE NOT EXISTS (SELECT 1 FROM employees e WHERE e.id = er.employee_id)
        "#
    )
    .fetch_one(pool)
    .await?;
    results.push(IntegrityCheckResult {
        check_name: "eNPS employee_id integrity".to_string(),
        passed: orphan_enps == 0,
        expected: 0,
        actual: orphan_enps,
        details: Some("Orphan eNPS responses with missing employee_id".to_string()),
    });

    // Check 8: All manager_ids (except CEO) exist in employees
    let orphan_managers: i64 = sqlx::query_scalar(
        r#"
        SELECT COUNT(*) FROM employees e
        WHERE e.manager_id IS NOT NULL
          AND NOT EXISTS (SELECT 1 FROM employees m WHERE m.id = e.manager_id)
        "#
    )
    .fetch_one(pool)
    .await?;
    results.push(IntegrityCheckResult {
        check_name: "Employee manager_id integrity".to_string(),
        passed: orphan_managers == 0,
        expected: 0,
        actual: orphan_managers,
        details: Some("Employees with invalid manager_id".to_string()),
    });

    Ok(results)
}

// ============================================================================
// Tests (issue #33: transaction wrapping)
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
    use std::time::Duration;

    async fn test_pool() -> DbPool {
        let options = SqliteConnectOptions::new()
            .filename(":memory:")
            .create_if_missing(true)
            .foreign_keys(true)
            .busy_timeout(Duration::from_secs(5));
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await
            .expect("connect :memory: pool");
        crate::db::run_migrations_for_tests(&pool)
            .await
            .expect("run migrations");
        pool
    }

    fn make_employee(id: &str, email: &str) -> ImportEmployee {
        ImportEmployee {
            id: id.to_string(),
            email: email.to_string(),
            full_name: format!("Test User {id}"),
            department: Some("Engineering".to_string()),
            job_title: None,
            manager_id: None,
            hire_date: Some("2024-01-15".to_string()),
            work_state: Some("CA".to_string()),
            status: Some("active".to_string()),
            date_of_birth: None,
            gender: None,
            ethnicity: None,
            termination_date: None,
            termination_reason: None,
        }
    }

    #[tokio::test]
    async fn clear_sample_data_succeeds_on_empty_db() {
        let pool = test_pool().await;
        clear_sample_data(&pool).await.expect("clear empty db");
    }

    #[tokio::test]
    async fn import_employees_bulk_happy_path() {
        let pool = test_pool().await;
        let employees = vec![
            make_employee("emp-1", "alice@example.com"),
            make_employee("emp-2", "bob@example.com"),
        ];

        let result = import_employees_bulk(&pool, employees)
            .await
            .expect("import succeeded");
        assert_eq!(result.inserted, 2);
        assert!(result.errors.is_empty(), "no errors expected: {:?}", result.errors);

        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM employees")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(count, 2);
    }

    #[tokio::test]
    async fn import_employees_bulk_rolls_back_on_duplicate_email() {
        // Two valid + one that collides on email UNIQUE — without the
        // transaction wrap, the first 2 used to persist before the 3rd
        // failed, leaving the DB in a partial state. Now: zero rows persist.
        let pool = test_pool().await;
        let employees = vec![
            make_employee("emp-1", "alice@example.com"),
            make_employee("emp-2", "bob@example.com"),
            make_employee("emp-3", "alice@example.com"), // duplicate email
        ];

        let result = import_employees_bulk(&pool, employees)
            .await
            .expect("call returns Ok with partial-failure result");
        assert_eq!(result.inserted, 0, "rollback must report zero inserted");
        assert_eq!(result.errors.len(), 1);
        assert!(
            result.errors[0].contains("emp-3"),
            "error should mention failing row: {}",
            result.errors[0]
        );

        // The critical assertion: nothing made it to disk.
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM employees")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(count, 0, "transaction must roll back the first 2 rows too");
    }

    async fn run(pool: &DbPool, sql: &'static str) {
        sqlx::query(sql).execute(pool).await.expect(sql);
    }

    async fn count(pool: &DbPool, sql: &'static str) -> i64 {
        sqlx::query_scalar(sql).fetch_one(pool).await.expect(sql)
    }

    fn sample_cycle(id: &str) -> ImportReviewCycle {
        ImportReviewCycle {
            id: id.to_string(),
            name: format!("Cycle {id}"),
            cycle_type: "annual".to_string(),
            start_date: "2024-01-01".to_string(),
            end_date: "2024-12-31".to_string(),
            status: "closed".to_string(),
        }
    }

    fn sample_rating(id: &str, employee_id: &str, cycle_id: &str) -> ImportRating {
        ImportRating {
            id: id.to_string(),
            employee_id: employee_id.to_string(),
            review_cycle_id: cycle_id.to_string(),
            reviewer_id: None,
            overall_rating: 4.0,
            goals_rating: None,
            competency_rating: None,
            submitted_at: None,
        }
    }

    fn sample_review(id: &str, employee_id: &str, cycle_id: &str) -> ImportReview {
        ImportReview {
            id: id.to_string(),
            employee_id: employee_id.to_string(),
            review_cycle_id: cycle_id.to_string(),
            reviewer_id: None,
            strengths: Some("samplestrength".to_string()),
            areas_for_improvement: None,
            accomplishments: None,
            manager_comments: None,
            submitted_at: None,
        }
    }

    fn sample_enps(id: &str, employee_id: &str) -> ImportEnps {
        ImportEnps {
            id: id.to_string(),
            employee_id: employee_id.to_string(),
            survey_date: "2024-06-15".to_string(),
            survey_name: "Q2 2024 Pulse".to_string(),
            score: 7,
            feedback_text: None,
            submitted_at: None,
        }
    }

    /// Load a small sample company through the same five calls the app makes.
    /// Returns the rows inserted by each, in load order.
    async fn load_sample_company(pool: &DbPool) -> Vec<usize> {
        let results = vec![
            import_review_cycles(
                pool,
                vec![sample_cycle("rc_2023_annual"), sample_cycle("rc_2024_annual")],
            )
            .await
            .unwrap(),
            import_employees_bulk(
                pool,
                vec![
                    make_employee("emp_s1", "margaret.chen@acmecorp.com"),
                    make_employee("emp_s2", "sam.lee@acmecorp.com"),
                ],
            )
            .await
            .unwrap(),
            import_ratings_bulk(
                pool,
                vec![
                    sample_rating("rat_s1", "emp_s1", "rc_2023_annual"),
                    sample_rating("rat_s2", "emp_s2", "rc_2024_annual"),
                ],
            )
            .await
            .unwrap(),
            import_reviews_bulk(pool, vec![sample_review("rev_s1", "emp_s1", "rc_2024_annual")])
                .await
                .unwrap(),
            import_enps_bulk(pool, vec![sample_enps("enps_s1", "emp_s1")])
                .await
                .unwrap(),
        ];
        for r in &results {
            assert!(r.errors.is_empty(), "sample load failed: {:?}", r.errors);
        }
        results.into_iter().map(|r| r.inserted).collect()
    }

    /// Real records next to the sample company. `real-1` reports to a sample
    /// employee and was rated and reviewed, by a sample employee, in the sample
    /// cycle rc_2024_annual. `real-2` uses only a cycle the user created.
    async fn add_real_records(pool: &DbPool) {
        run(pool, "INSERT INTO review_cycles (id, name, cycle_type, start_date, end_date)
                   VALUES ('cycle-real', 'H1', 'semi-annual', '2026-01-01', '2026-06-30')").await;
        run(pool, "INSERT INTO employees (id, email, full_name, manager_id) VALUES
                   ('real-1', 'jane@realco.com', 'Jane Real', 'emp_s1'),
                   ('real-2', 'omar@realco.com', 'Omar Real', 'real-1')").await;
        run(pool, "INSERT INTO performance_ratings
                   (id, employee_id, review_cycle_id, overall_rating, reviewer_id) VALUES
                   ('rat-real-1', 'real-1', 'rc_2024_annual', 4.5, 'emp_s1'),
                   ('rat-real-2', 'real-2', 'cycle-real', 3.5, 'real-1')").await;
        run(pool, "INSERT INTO performance_reviews
                   (id, employee_id, review_cycle_id, strengths, reviewer_id) VALUES
                   ('rev-real-1', 'real-1', 'rc_2024_annual', 'realstrength', 'emp_s1')").await;
        run(pool, "INSERT INTO review_highlights (id, review_id, employee_id, review_cycle_id)
                   VALUES ('hl-real-1', 'rev-real-1', 'real-1', 'rc_2024_annual')").await;
        run(pool, "INSERT INTO enps_responses (id, employee_id, score, survey_date)
                   VALUES ('enps-real-1', 'real-1', 9, '2026-03-01')").await;
    }

    async fn assert_real_records_intact(pool: &DbPool) {
        assert_eq!(count(pool, "SELECT COUNT(*) FROM employees WHERE id IN ('real-1', 'real-2') AND is_sample = 0").await, 2);
        assert_eq!(count(pool, "SELECT COUNT(*) FROM performance_ratings WHERE (id = 'rat-real-1' AND overall_rating = 4.5 AND review_cycle_id = 'rc_2024_annual') OR (id = 'rat-real-2' AND overall_rating = 3.5 AND reviewer_id = 'real-1')").await, 2);
        assert_eq!(count(pool, "SELECT COUNT(*) FROM performance_reviews WHERE id = 'rev-real-1' AND strengths = 'realstrength'").await, 1);
        assert_eq!(count(pool, "SELECT COUNT(*) FROM review_highlights WHERE id = 'hl-real-1'").await, 1);
        assert_eq!(count(pool, "SELECT COUNT(*) FROM enps_responses WHERE id = 'enps-real-1' AND score = 9").await, 1);
        assert_eq!(count(pool, "SELECT COUNT(*) FROM review_cycles WHERE id = 'cycle-real' AND is_sample = 0").await, 1);
        assert_eq!(count(pool, "SELECT COUNT(*) FROM employees WHERE id = 'real-2' AND manager_id = 'real-1'").await, 1);
    }

    /// The data loss bug: clearing the sample company emptied all five tables,
    /// real rows included.
    #[tokio::test]
    async fn clear_sample_data_keeps_every_real_record() {
        let pool = test_pool().await;
        load_sample_company(&pool).await;
        add_real_records(&pool).await;

        clear_sample_data(&pool).await.expect("clear succeeded");

        assert_real_records_intact(&pool).await;
        // The sample company is gone, and nothing but the real rows is left.
        assert_eq!(count(&pool, "SELECT COUNT(*) FROM employees").await, 2);
        assert_eq!(count(&pool, "SELECT COUNT(*) FROM performance_ratings").await, 2);
        assert_eq!(count(&pool, "SELECT COUNT(*) FROM performance_reviews").await, 1);
        assert_eq!(count(&pool, "SELECT COUNT(*) FROM enps_responses").await, 1);
        // rc_2023_annual had only sample ratings; rc_2024_annual holds real-1's.
        assert_eq!(count(&pool, "SELECT COUNT(*) FROM review_cycles WHERE id = 'rc_2023_annual'").await, 0);
        assert_eq!(count(&pool, "SELECT COUNT(*) FROM review_cycles WHERE id = 'rc_2024_annual'").await, 1);
        // Links from real rows to deleted sample people are cleared, not left dangling.
        assert_eq!(count(&pool, "SELECT COUNT(*) FROM employees WHERE id = 'real-1' AND manager_id IS NULL").await, 1);
        assert_eq!(count(&pool, "SELECT COUNT(*) FROM performance_ratings WHERE id = 'rat-real-1' AND reviewer_id IS NULL").await, 1);
        assert_eq!(count(&pool, "SELECT COUNT(*) FROM pragma_foreign_key_check").await, 0);
        // Review search follows: the real review is findable, the sample one is not.
        assert_eq!(count(&pool, "SELECT COUNT(*) FROM performance_reviews_fts WHERE performance_reviews_fts MATCH 'realstrength'").await, 1);
        assert_eq!(count(&pool, "SELECT COUNT(*) FROM performance_reviews_fts WHERE performance_reviews_fts MATCH 'samplestrength'").await, 0);
    }

    /// Clear and load again, twice, with real records present: the sample
    /// company comes back whole around the kept cycle and real rows never move.
    #[tokio::test]
    async fn sample_company_reloads_alongside_real_records() {
        let pool = test_pool().await;
        assert_eq!(load_sample_company(&pool).await, vec![2, 2, 2, 1, 1]);
        add_real_records(&pool).await;

        for _ in 0..2 {
            clear_sample_data(&pool).await.expect("clear succeeded");
            // One cycle was kept for real-1, so one of the two is inserted.
            assert_eq!(load_sample_company(&pool).await, vec![1, 2, 2, 1, 1]);
            assert_real_records_intact(&pool).await;
            assert_eq!(count(&pool, "SELECT COUNT(*) FROM employees WHERE is_sample = 1").await, 2);
            assert_eq!(count(&pool, "SELECT COUNT(*) FROM review_cycles WHERE is_sample = 1").await, 2);
        }
    }

    /// With no real records, a clear still removes the whole sample company.
    #[tokio::test]
    async fn clear_sample_data_empties_a_sample_only_database() {
        let pool = test_pool().await;
        load_sample_company(&pool).await;
        clear_sample_data(&pool).await.expect("clear succeeded");
        assert_eq!(
            count(&pool, "SELECT (SELECT COUNT(*) FROM employees) + (SELECT COUNT(*) FROM review_cycles)
                        + (SELECT COUNT(*) FROM performance_ratings) + (SELECT COUNT(*) FROM performance_reviews)
                        + (SELECT COUNT(*) FROM enps_responses)").await,
            0
        );
    }

    /// A user can edit a sample employee into a real person. Changing the email
    /// takes the row out of the reset, with its ratings, and a reload must not
    /// overwrite it or trip over it.
    #[tokio::test]
    async fn sample_employee_edited_into_a_real_person_is_kept() {
        let pool = test_pool().await;
        load_sample_company(&pool).await;
        run(&pool, "UPDATE employees SET email = 'sam@realco.com', full_name = 'Sam Real' WHERE id = 'emp_s2'").await;

        clear_sample_data(&pool).await.expect("clear succeeded");
        assert_eq!(count(&pool, "SELECT COUNT(*) FROM employees").await, 1);
        assert_eq!(count(&pool, "SELECT COUNT(*) FROM performance_ratings WHERE employee_id = 'emp_s2'").await, 1);

        assert_eq!(load_sample_company(&pool).await, vec![1, 1, 1, 1, 1]);
        assert_eq!(count(&pool, "SELECT COUNT(*) FROM employees WHERE id = 'emp_s2' AND full_name = 'Sam Real'").await, 1);
    }

    /// #106: rows inserted through the bulk path are sample/test data and must
    /// be tagged is_sample = 1 so the trial employee limit ignores them.
    #[tokio::test]
    async fn bulk_imported_employees_are_flagged_as_sample() {
        let pool = test_pool().await;
        let employees = vec![make_employee("emp-1", "alice@example.com")];
        import_employees_bulk(&pool, employees)
            .await
            .expect("import succeeded");

        let flagged: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM employees WHERE is_sample = 1")
                .fetch_one(&pool)
                .await
                .expect("count sample-flagged rows");
        assert_eq!(flagged, 1, "bulk-imported employees must be tagged is_sample = 1");
    }

    /// #118: auto-extraction of review highlights must skip reviews that belong
    /// to sample-flagged (is_sample = 1) employees. Otherwise a fresh install
    /// with a stored provider key silently spends real API credits analyzing
    /// the bundled 100-employee sample dataset and stalls onboarding at 75%.
    #[tokio::test]
    async fn sample_employee_reviews_are_excluded_from_auto_extraction() {
        let pool = test_pool().await;
        // Both land via the bulk path (is_sample = 1); flip emp-real to a real
        // employee so the pool holds one of each — schema-agnostic setup.
        import_employees_bulk(
            &pool,
            vec![
                make_employee("emp-sample", "sample@acmecorp.com"),
                make_employee("emp-real", "real@example.com"),
            ],
        )
        .await
        .expect("import succeeded");
        sqlx::query("UPDATE employees SET is_sample = 0 WHERE id = ?")
            .bind("emp-real")
            .execute(&pool)
            .await
            .expect("flip emp-real to non-sample");

        let inserted = vec![
            ("rev-sample".to_string(), "emp-sample".to_string()),
            ("rev-real".to_string(), "emp-real".to_string()),
        ];

        let eligible = reviews_eligible_for_extraction(&pool, &inserted).await;

        assert_eq!(
            eligible,
            vec!["rev-real".to_string()],
            "only the non-sample employee's review should be queued for extraction"
        );
    }
}
