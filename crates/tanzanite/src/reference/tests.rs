use super::*;
use crate::ResourceBuilder;

#[test]
fn whole_service_imports_preserve_names_and_allow_reciprocal_references() {
    let app = ResourceBuilder::new();
    let web = app.add_container("web", "web").endpoint("http", 80);
    let api = app.add_process("catalog-api", "server");
    web.reference(api).reference("catalog-api".to_string());
    api.http_endpoint("PORT")
        .endpoint("db-admin", 5000)
        .reference(web);
    let http = api.get_endpoint("http");
    let admin = api.get_endpoint("db-admin");
    app.validate().unwrap();
    let model = app.model();
    for resource in &model.resources {
        assert_eq!(resource.references.len(), 1);
        assert!(resource.wait_dependencies().next().is_none());
    }
    assert_eq!(
        model.reference_env(&model.resources[0]).unwrap(),
        BTreeMap::from([
            ("services__catalog-api__http__0".into(), http.url()),
            ("services__catalog-api__db-admin__0".into(), admin.url()),
        ])
    );
}

#[test]
fn named_endpoints_and_connection_strings_are_independent() {
    let app = ResourceBuilder::new();
    let db = app.add_container("db", "postgres");
    let sql = db.endpoint("sql", 5432).get_endpoint("sql");
    let metrics = db.endpoint("metrics", 8000).get_endpoint("metrics");
    db.connection_string(sql.address());
    app.add_process("migrate", "migrate")
        .run_to_completion()
        .reference("db")
        .reference_as("db", "Orders_DB")
        .reference_as(&sql, "data")
        .reference_as(sql.clone(), "data")
        .reference_as(&metrics, "data")
        .reference_as(&metrics, "admin");
    app.validate().unwrap();
    let model = app.model();
    let task = &model.resources[1];
    assert!(!model.is_pre_start_task(task));
    assert_eq!(task.references.len(), 5);
    assert_eq!(
        model.reference_env(task).unwrap(),
        BTreeMap::from([
            ("ConnectionStrings__db".into(), sql.address()),
            ("ConnectionStrings__Orders_DB".into(), sql.address()),
            ("services__data__sql__0".into(), sql.url()),
            ("services__data__metrics__0".into(), metrics.url()),
            ("services__admin__metrics__0".into(), metrics.url()),
        ])
    );
}

#[test]
fn explicit_values_override_generated_variables_in_either_order() {
    let app = ResourceBuilder::new();
    app.add_process("db", "run").connection_string("external");
    app.add_process("api", "run").endpoint("http", 5000);
    app.add_container("client", "client")
        .env("ConnectionStrings__db", "local")
        .reference("db")
        .reference("api")
        .env("services__api__http__0", "override");
    app.add_process("task", "task")
        .reference("db")
        .run_to_completion();
    app.validate().unwrap();
    let model = app.model();
    assert!(model.reference_env(&model.resources[2]).unwrap().is_empty());
    let task = &model.resources[3];
    assert!(!model.is_pre_start_task(task));
    assert_eq!(
        model.reference_env(task).unwrap()["ConnectionStrings__db"],
        "external".into()
    );
}

#[test]
fn generated_variables_respect_platform_case_rules_and_port_reservations() {
    let app = ResourceBuilder::new();
    app.add_process("api", "run").endpoint("http", 5000);
    app.add_process("client", "client")
        .reference("api")
        .env("SERVICES__API__HTTP__0", "manual");
    app.validate().unwrap();
    let model = app.model();
    assert_eq!(
        model.reference_env(&model.resources[1]).unwrap().is_empty(),
        cfg!(windows)
    );

    app.add_process("other", "other")
        .reference("api")
        .http_endpoint("services__api__http__0");
    let error = app.validate().unwrap_err().to_string();
    assert!(
        error.contains("already assigned") && error.contains("other"),
        "{error}"
    );
}

#[test]
fn validates_aliases_and_rejects_distinct_providers_under_one_alias() {
    for alias in ["", "a__b", "foo-", "_bad", "bad key", "a=b", "a\0b"] {
        let app = ResourceBuilder::new();
        app.add_container("api", "api").endpoint("http", 8080);
        app.add_process("worker", "worker")
            .reference_as("api", alias);
        assert!(app.validate().unwrap_err().to_string().contains("alias"));
    }
    let app = ResourceBuilder::new();
    app.add_process("one", "one").connection_string("secret");
    app.add_process("two", "two").connection_string("secret");
    app.add_process("client", "client")
        .reference("one")
        .reference_as("two", "one");
    let error = app.validate().unwrap_err().to_string();
    assert!(
        error.contains("conflict") && !error.contains("secret"),
        "{error}"
    );
}

#[test]
fn references_require_a_service_and_an_exported_value() {
    for (target, reason) in [
        ("unknown", "unknown resource"),
        ("build", "startup task"),
        ("worker", "no endpoints"),
    ] {
        let app = ResourceBuilder::new();
        app.add_process("build", "run").run_to_completion();
        app.add_process("worker", "run");
        app.add_process("consumer", "run").reference(target);
        let error = app.validate().unwrap_err().to_string();
        assert!(error.contains(target) && error.contains(reason), "{error}");
    }
    let app = ResourceBuilder::new();
    let missing = app
        .add_container("cache", "redis")
        .connection_string("secret")
        .get_endpoint("missing");
    app.add_process("api", "run").reference(missing);
    let error = app.validate().unwrap_err().to_string();
    assert!(error.contains("cache.missing") && !error.contains("secret"));
}

#[test]
fn connection_strings_can_only_export_the_providers_own_endpoints() {
    for other in [false, true] {
        let app = ResourceBuilder::new();
        let http = app
            .add_process("server", "run")
            .endpoint("http", 8080)
            .get_endpoint("http");
        let db = app.add_container("db", "db");
        let endpoint = if other {
            http
        } else {
            db.get_endpoint("missing")
        };
        db.connection_string(endpoint.url());
        let error = app.validate().unwrap_err().to_string();
        assert!(
            error.contains("connection string") && error.contains("db"),
            "{error}"
        );
    }
    let app = ResourceBuilder::new();
    app.add_process("build", "run")
        .connection_string("secret")
        .run_to_completion();
    let error = app.validate().unwrap_err().to_string();
    assert!(error.contains("startup task") && !error.contains("secret"));
}

#[test]
fn every_endpoint_projection_validates_the_target() {
    let endpoint = EndpointRef {
        resource: "cache".into(),
        endpoint: "missing".into(),
    };
    for value in [
        endpoint.address(),
        endpoint.url(),
        endpoint.host(),
        endpoint.port(),
    ] {
        assert_eq!(value.endpoint(), Some(&endpoint));
        let app = ResourceBuilder::new();
        app.add_process("cache", "run").endpoint("redis", 6379);
        app.add_container("client", "client").env("VALUE", value);
        assert!(app
            .validate()
            .unwrap_err()
            .to_string()
            .contains("cache.missing"));
    }
    assert_eq!(EnvValue::from("literal").endpoint(), None);
}

#[test]
fn schemes_infer_protocols_and_support_overrides_before_or_after_declaration() {
    let app = ResourceBuilder::new();
    app.add_process("api", "run")
        .endpoint("http", 8080)
        .endpoint("https", 8443)
        .endpoint("other", 7000)
        .endpoint_scheme("admin", "https")
        .listen_tcp("admin", "PORT")
        .endpoint("db", 9000)
        .endpoint_scheme("db", "postgres+custom");
    app.validate().unwrap();
    let endpoints = &app.model().resources[0].endpoints;
    assert_eq!(
        endpoints.iter().map(|e| e.scheme()).collect::<Vec<_>>(),
        ["http", "https", "tcp", "https", "postgres+custom"]
    );

    app.add_container("db", "db")
        .endpoint_scheme("missing", "tcp");
    assert!(app
        .validate()
        .unwrap_err()
        .to_string()
        .contains("db.missing"));
    for scheme in ["", "1http", "http://", "a b", "a_b", "a\n"] {
        let app = ResourceBuilder::new();
        app.add_container("db", "db")
            .endpoint_scheme("sql", scheme)
            .endpoint("sql", 5432);
        assert!(app.validate().unwrap_err().to_string().contains("scheme"));
    }
}
