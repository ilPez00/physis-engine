use physis_kernel::Observation;
use physis_service::{handle_with, Config, Response};
use serde_json::{json, Value};

fn config(root: &std::path::Path) -> Config {
    Config {
        token: "test-token".into(),
        scan_root: None,
        data_dir: Some(root.into()),
    }
}

fn call(
    c: &Config,
    method: &str,
    path: &str,
    query: &str,
    body: Option<Value>,
    tenant: &str,
) -> Response {
    handle_with(
        c,
        method,
        path,
        query,
        body.as_ref().map(Value::to_string).as_deref(),
        Some("test-token"),
        Some(tenant),
    )
}

fn payload(score: f64) -> Value {
    json!({"dream_id":"d1", "score":score, "grader":"operator", "basis":"reviewed"})
}

fn decoded(r: &Response) -> Value {
    serde_json::from_str(&r.body).expect("JSON response")
}

#[test]
fn unreadable_grade_log_is_not_an_empty_or_ungraded_world() {
    let dir = tempfile::tempdir().unwrap();
    let c = config(dir.path());
    assert_eq!(
        call(
            &c,
            "POST",
            "/api/v1/goals",
            "",
            Some(json!({"prompt":"ship"})),
            "a"
        )
        .status,
        200
    );
    std::fs::create_dir(dir.path().join("dream-grades.jsonl")).unwrap();
    for (method, path, body) in [
        ("GET", "/api/v1/dream/grades", None),
        (
            "POST",
            "/api/v1/dream/generate",
            Some(json!({"force":true})),
        ),
    ] {
        let r = call(&c, method, path, "", body, "a");
        assert_eq!(r.status, 503, "{path}: {}", r.body);
        assert!(decoded(&r)["error"]
            .as_str()
            .unwrap()
            .contains("dream-grades.jsonl"));
    }
}

#[test]
fn invalid_utf8_is_an_unavailable_log_not_an_empty_history() {
    let dir = tempfile::tempdir().unwrap();
    let c = config(dir.path());
    std::fs::write(dir.path().join("dream-grades.jsonl"), [0xff, 0xfe]).unwrap();
    for (method, path) in [
        ("GET", "/api/v1/dream/grades"),
        ("POST", "/api/v1/dream/generate"),
    ] {
        let r = call(&c, method, path, "", None, "a");
        assert_eq!(
            r.status, 503,
            "even an empty board must not hide the read error: {}",
            r.body
        );
    }
}

#[test]
fn malformed_and_invalid_grades_are_counted_on_both_read_surfaces() {
    let dir = tempfile::tempdir().unwrap();
    let c = config(dir.path());
    assert_eq!(
        call(
            &c,
            "POST",
            "/api/v1/goals",
            "",
            Some(json!({"prompt":"ship"})),
            "a"
        )
        .status,
        200
    );
    let r = call(
        &c,
        "POST",
        "/api/v1/dream/grade",
        "",
        Some(payload(0.4)),
        "a",
    );
    assert_eq!(r.status, 200, "{}", r.body);
    let path = dir.path().join("dream-grades.jsonl");
    let valid = std::fs::read_to_string(&path).unwrap();
    let base: Observation = serde_json::from_str(valid.trim()).unwrap();
    let mut text = valid;
    for (field, value) in [
        ("score", "NaN"),
        ("score", "1.5"),
        ("score", "not-a-number"),
        ("basis", " "),
        ("grader", " "),
    ] {
        let mut invalid = base.clone();
        invalid.props.insert(field.into(), value.into());
        text.push_str(&serde_json::to_string(&invalid).unwrap());
        text.push('\n');
    }
    let mut missing_id = base;
    missing_id.subject = "grade:".into();
    text.push_str(&serde_json::to_string(&missing_id).unwrap());
    text.push_str("\n{torn");
    std::fs::write(&path, text).unwrap();
    for (method, path, body) in [
        ("GET", "/api/v1/dream/grades", None),
        (
            "POST",
            "/api/v1/dream/generate",
            Some(json!({"force":true})),
        ),
    ] {
        let r = call(&c, method, path, "", body, "a");
        assert_eq!(r.status, 200, "{}", r.body);
        assert_eq!(decoded(&r)["skipped_lines"], 7, "{path}: {}", r.body);
        if method == "GET" {
            assert_eq!(
                decoded(&r)["grades"][0]["score"],
                0.4,
                "invalid later grades must not replace the valid record"
            );
        }
    }
    let r = call(
        &c,
        "POST",
        "/api/v1/dream/grade",
        "",
        Some(payload(0.8)),
        "a",
    );
    assert_eq!(r.status, 200, "{}", r.body);
    let r = call(&c, "GET", "/api/v1/dream/grades", "", None, "a");
    assert_eq!(
        decoded(&r)["grades"][0]["score"],
        0.8,
        "a valid later grade wins after the damaged records"
    );
    assert_eq!(decoded(&r)["skipped_lines"], 7);
}

#[test]
fn accepted_grade_after_an_unterminated_tail_survives_the_fold() {
    let dir = tempfile::tempdir().unwrap();
    let c = config(dir.path());
    let path = dir.path().join("dream-grades.jsonl");
    std::fs::write(&path, "{torn").unwrap();
    let r = call(
        &c,
        "POST",
        "/api/v1/dream/grade",
        "",
        Some(payload(0.7)),
        "a",
    );
    assert_eq!(r.status, 200, "{}", r.body);
    let listed = call(&c, "GET", "/api/v1/dream/grades", "", None, "a");
    assert_eq!(
        decoded(&listed)["count"],
        1,
        "a successful append must be readable: {}",
        listed.body
    );
    assert_eq!(decoded(&listed)["grades"][0]["score"], 0.7);
    assert_eq!(decoded(&listed)["skipped_lines"], 1);
    assert!(
        std::fs::read_to_string(path)
            .unwrap()
            .starts_with("{torn\n"),
        "the torn bytes stay as evidence"
    );
}

#[test]
fn score_bounds_are_checked_before_narrowing_to_f32() {
    let dir = tempfile::tempdir().unwrap();
    let c = config(dir.path());
    for score in [1.00000001, -1.0e-50] {
        let r = call(
            &c,
            "POST",
            "/api/v1/dream/grade",
            "",
            Some(payload(score)),
            "a",
        );
        assert_eq!(r.status, 400, "score {score}: {}", r.body);
    }
    assert!(
        !dir.path().join("dream-grades.jsonl").exists(),
        "refusals do not append"
    );
    assert_eq!(
        call(
            &c,
            "POST",
            "/api/v1/dream/grade",
            "",
            Some(payload(0.3)),
            "a"
        )
        .status,
        200
    );
    let before = std::fs::read(dir.path().join("dream-grades.jsonl")).unwrap();
    assert_eq!(
        call(
            &c,
            "POST",
            "/api/v1/dream/grade",
            "",
            Some(payload(1.00000001)),
            "a"
        )
        .status,
        400
    );
    assert_eq!(
        std::fs::read(dir.path().join("dream-grades.jsonl")).unwrap(),
        before,
        "a refusal leaves existing history byte-identical"
    );
}

#[test]
fn routed_grades_stay_tenant_scoped_and_leave_goals_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let c = config(dir.path());
    for tenant in ["a", "b"] {
        assert_eq!(
            call(
                &c,
                "POST",
                "/api/v1/goals",
                "",
                Some(json!({"prompt":"ship"})),
                tenant
            )
            .status,
            200
        );
    }
    let goals = std::fs::read(dir.path().join("goals.jsonl")).unwrap();
    let generated = call(
        &c,
        "POST",
        "/api/v1/dream/generate",
        "",
        Some(json!({"force":true, "count":1})),
        "a",
    );
    let id = decoded(&generated)["dreams"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    for (tenant, score) in [("a", 0.2), ("b", 0.9), ("a", 0.6)] {
        let mut body = payload(score);
        body["dream_id"] = json!(id);
        assert_eq!(
            call(&c, "POST", "/api/v1/dream/grade", "", Some(body), tenant).status,
            200
        );
    }
    for (tenant, score) in [("a", 0.6), ("b", 0.9)] {
        let r = call(
            &c,
            "GET",
            "/api/v1/dream/grades",
            &format!("dream_id={id}&limit=1"),
            None,
            tenant,
        );
        assert_eq!(decoded(&r)["count"], 1);
        assert_eq!(decoded(&r)["grades"][0]["score"], score);
    }
    for (tenant, query) in [("c", ""), ("a", "dream_id=unknown"), ("a", "limit=0")] {
        let r = call(&c, "GET", "/api/v1/dream/grades", query, None, tenant);
        assert_eq!(decoded(&r)["grades"], json!([]));
    }
    for (tenant, score) in [("a", 0.6), ("b", 0.9)] {
        let joined = call(
            &c,
            "POST",
            "/api/v1/dream/generate",
            "",
            Some(json!({"force":true, "count":1})),
            tenant,
        );
        assert_eq!(decoded(&joined)["dreams"][0]["id"], id);
        assert_eq!(
            decoded(&joined)["dreams"][0]["grade"],
            score,
            "generate joins only {tenant}'s grade"
        );
    }
    let log = std::fs::read_to_string(dir.path().join("dream-grades.jsonl")).unwrap();
    assert_eq!(log.lines().count(), 3, "history is not rewritten");
    assert_eq!(
        std::fs::read(dir.path().join("goals.jsonl")).unwrap(),
        goals
    );
    for path in ["/api/v1/dream/grade", "/api/v1/dream/grades"] {
        let method = if path.ends_with("grades") {
            "GET"
        } else {
            "POST"
        };
        let r = handle_with(&c, method, path, "", None, None, Some("a"));
        assert_eq!(r.status, 401, "{path} is not a public route");
    }
}
