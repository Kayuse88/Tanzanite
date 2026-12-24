use anyhow::Result;
use serde_json::Value;
use std::fs;
use tanzanite_host::{expr, Host};
use tanzanite_postgres::PostgresExt;
use tanzanite_redis::RedisExt;

#[test]
fn compose_exports_symbolic_inputs_and_database_dependencies() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let host = Host::new();
    let cache = host.add_redis("cache").data_volume();
    let secret = host
        .add_secret("db-pass")
        .from_env("TEST_PUBLISH_PASSWORD")
        .default("never-in-yaml");
    let pg = host.add_postgres_password("pg", secret);
    let db = pg.add_database("orders");
    let archive = pg.add_database("audit");
    let migrate = host
        .add_process("migrate", "./migrate")
        .publish_image("example/migrate:1")
        .reference(db)
        .wait(db)
        .run_to_completion();
    let api = host
        .add_process_with("api", "project", async {
            panic!("publish polled preparation")
        })
        .publish_image("example/api:1")
        .http_endpoint("PORT")
        .replicas(2)
        .reference(cache)
        .wait(cache)
        .reference_as(archive, "archive")
        .wait_completion(migrate)
        .env("MESSAGE", expr!("$notExpanded:", secret));
    host.add_container("web", "example/web:1")
        .reference(api)
        .wait_start(api)
        .explicit_start();
    let app = host.build()?;
    let yaml = app.publish(dir.path())?;
    let text = fs::read_to_string(yaml)?;
    assert!(!text.contains("never-in-yaml"));
    let env = fs::read_to_string(dir.path().join(".env.example"))?;
    assert!(!env.contains("never-in-yaml"));
    assert!(env.contains("TANZANITE_PARAMETER_DB_PASS="));
    let doc: Value = serde_yaml::from_str(&text)?;
    let services = &doc["services"];
    assert_eq!(services["api"]["deploy"]["replicas"], 2);
    assert_eq!(services["api"]["environment"]["PORT"], "8080");
    let conn = services["api"]["environment"]["ConnectionStrings__archive"]
        .as_str()
        .unwrap();
    assert!(conn.starts_with("postgresql://postgres:"));
    assert!(conn.contains("TANZANITE_PARAMETER_DB_PASS_URLENCODED"));
    assert!(conn.ends_with("@pg:5432/audit"));
    assert!(services["api"]["environment"]["MESSAGE"]
        .as_str()
        .unwrap()
        .starts_with("$$notExpanded:"));
    assert_eq!(
        services["api"]["depends_on"]["cache"]["condition"],
        "service_healthy"
    );
    assert_eq!(
        services["api"]["depends_on"]["migrate"]["condition"],
        "service_completed_successfully"
    );
    assert_eq!(
        services["web"]["environment"]["services__api__http__0"],
        "http://api:8080"
    );
    assert_eq!(services["web"]["profiles"][0], "manual");
    assert!(doc["configs"]["pg-init"]["content"]
        .as_str()
        .unwrap()
        .contains("CREATE DATABASE \"audit\""));
    assert_eq!(services["pg"]["environment"]["POSTGRES_DB"], "orders");
    Ok(())
}

#[test]
fn publish_refuses_unmapped_processes_and_user_owned_output() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let host = Host::new();
    host.add_process("web", "bin");
    assert!(host
        .build()?
        .publish(dir.path())
        .unwrap_err()
        .to_string()
        .contains("publish_image"));
    let host = Host::new();
    host.add_container("app", "alpine");
    let app = host.build()?;
    let path = dir.path().join("compose.yaml");
    fs::write(&path, "original")?;
    assert!(app.publish(dir.path()).is_err());
    assert_eq!(fs::read_to_string(path)?, "original");
    assert!(!dir.path().join(".env.example").exists());
    Ok(())
}

#[test]
fn file_context_and_literal_arguments_are_preserved() -> Result<()> {
    let dir = tempfile::tempdir()?;
    fs::write(dir.path().join("Buildfile"), "FROM scratch\n")?;
    let host = Host::new();
    host.add_dockerfile("web", dir.path())
        .dockerfile("Buildfile")
        .build_stage("stage")
        .build_arg("VALUE", "$LITERAL")
        .args(["one two", "$arg"])
        .entrypoint("server")
        .bind_mount_read_only(dir.path(), "/assets")
        .volume("cache", "/cache");
    let path = host.build()?.publish(dir.path())?;
    let doc: Value = serde_yaml::from_str(&fs::read_to_string(path)?)?;
    let web = &doc["services"]["web"];
    assert_eq!(web["build"]["dockerfile"], "Buildfile");
    assert_eq!(web["build"]["args"]["VALUE"], "$$LITERAL");
    assert_eq!(web["command"][0], "one two");
    assert_eq!(web["volumes"][0]["read_only"], true);
    assert_eq!(doc["volumes"]["named-cache"]["name"], "cache");
    Ok(())
}

#[test]
fn database_references_use_the_owner_for_dependencies_and_aliases_for_clients() -> Result<()> {
    use tanzanite_mysql::MySqlExt;
    let host = Host::new();
    let first = host.add_postgres("pg").add_database("orders");
    let second = host.add_mysql("mysql").add_database("orders");
    host.add_process("web", "serve")
        .wait(first)
        .reference_as(first, "new")
        .wait_start(second)
        .reference_as(second, "legacy");
    let app = host.build()?;
    let model = app.model();
    let web = &model.resources[2];
    assert_eq!(web.wait_for_ready[0].name, "pg");
    assert_eq!(web.wait_for_start[0].name, "mysql");
    let env = model.reference_env(web)?;
    assert_eq!(
        env["ConnectionStrings__new"],
        model.resources[0].database_connection("orders").unwrap()
    );
    assert_eq!(
        env["ConnectionStrings__legacy"],
        model.resources[1].database_connection("orders").unwrap()
    );
    assert_eq!(env.len(), 2);
    Ok(())
}

#[test]
fn invalid_store_options_fail_before_publication_or_startup() {
    let host = Host::new();
    host.add_postgres_password("pg", host.add_parameter("public"));
    assert!(host
        .validate()
        .unwrap_err()
        .to_string()
        .contains("non-optional secret"));
    let host = Host::new();
    host.add_redis_password("cache", host.add_secret("private").optional());
    assert!(host
        .validate()
        .unwrap_err()
        .to_string()
        .contains("non-optional secret"));
    let host = Host::new();
    host.add_redis("cache").replicas(2);
    assert!(host
        .validate()
        .unwrap_err()
        .to_string()
        .contains("single writer"));

    for name in [
        "",
        "x'y",
        "not.valid",
        "bad/name",
        "has space",
        &"x".repeat(64),
    ] {
        let host = Host::new();
        let pg = host.add_postgres("pg");
        pg.add_database("orders");
        pg.add_database(name);
        assert!(host
            .validate()
            .unwrap_err()
            .to_string()
            .contains("invalid database"));
    }
    let host = Host::new();
    let pg = host.add_postgres("pg");
    pg.add_database("orders");
    pg.add_database("orders");
    assert!(host
        .validate()
        .unwrap_err()
        .to_string()
        .contains("duplicate database"));

    let host = Host::new();
    let pg = host.add_postgres("pg");
    pg.add_database("orders");
    pg.add_database("archive");
    pg.bind_mount(".", "/docker-entrypoint-initdb.d/10-tanzanite.sql");
    assert!(host
        .validate()
        .unwrap_err()
        .to_string()
        .contains("duplicate mount"));
}

#[test]
fn compose_rejects_colliding_uri_companion_keys_before_writing() -> Result<()> {
    let host = Host::new();
    let cache = host.add_redis("cache");
    host.add_container("web", "example/web:1").reference(cache);
    host.add_parameter("cache-password-urlencoded");
    let dir = tempfile::tempdir()?;
    let error = host.build()?.publish(dir.path()).unwrap_err();
    assert!(error.to_string().contains("ambiguous Compose variable"));
    assert!(fs::read_dir(dir.path())?.next().is_none());
    Ok(())
}
