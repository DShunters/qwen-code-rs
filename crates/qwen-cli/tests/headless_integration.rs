//! End-to-end CLI tests against a loopback mock provider (no internet calls).

use std::path::Path;

use qwen_testkit::{MockProvider, MockTurn};

fn write_settings(config_dir: &Path, base_url: &str, extra: &str) -> std::io::Result<()> {
    let settings = format!(
        r#"{{
  "providers": {{
    "default": {{
      "type": "openai-compatible",
      "protocol": "openai",
      "baseUrl": "{base_url}",
      {extra}
      "model": "mock-model",
      "allowPrivateEndpoints": true,
      "allowInsecureLocalhost": true
    }}
  }}
}}"#
    );
    std::fs::write(config_dir.join("settings.json"), settings)
}

type TestEnv = (tempfile::TempDir, std::path::PathBuf, std::path::PathBuf);

fn make_env() -> std::io::Result<TestEnv> {
    let dir = tempfile::tempdir()?;
    let workspace = dir.path().join("workspace");
    let config_dir = dir.path().join("config");
    std::fs::create_dir_all(&workspace)?;
    std::fs::create_dir_all(&config_dir)?;
    Ok((dir, workspace, config_dir))
}

fn command(workspace: &Path, config_dir: &Path) -> tokio::process::Command {
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_qwen"));
    command
        .arg("--config-dir")
        .arg(config_dir)
        .arg("--cwd")
        .arg(workspace)
        .env("DEFAULT_API_KEY", "test-key")
        .env_remove("QWEN_BASE_URL")
        .env_remove("OPENAI_BASE_URL")
        .env_remove("QWEN_EMBEDDINGS_BASE_URL")
        .env_remove("QWEN_EMBEDDINGS_MODEL");
    command
}

#[tokio::test]
async fn headless_text_uses_configured_endpoint() {
    let (_dir, workspace, config_dir) = make_env().unwrap();
    let provider = MockProvider::start(vec![MockTurn::text(&["Hello", " world"])])
        .await
        .unwrap();
    write_settings(
        &config_dir,
        &provider.base_url,
        r#""embeddingsBaseUrl": "https://embed.example.invalid/v1","#,
    )
    .unwrap();

    let output = command(&workspace, &config_dir)
        .args(["--output-format", "text", "--prompt", "say hi"])
        .output()
        .await
        .unwrap();
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout), "Hello world\n");

    let requests = provider.requests().await;
    assert_eq!(requests.len(), 1);
    let request = requests[0].to_ascii_lowercase();
    assert!(request.starts_with("post /v1/chat/completions "));
    assert!(request.contains("authorization: bearer test-key"));
    assert!(request.contains("say hi"));
}

#[tokio::test]
async fn headless_json_and_stream_json_emit_machine_readable_stdout() {
    let (_dir, workspace, config_dir) = make_env().unwrap();
    let provider = MockProvider::start(vec![MockTurn::text(&["one"]), MockTurn::text(&["two"])])
        .await
        .unwrap();
    write_settings(&config_dir, &provider.base_url, "").unwrap();

    let output = command(&workspace, &config_dir)
        .args(["--output-format", "json", "-p", "first"])
        .output()
        .await
        .unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    let value: serde_json::Value = serde_json::from_str(stdout.trim()).unwrap();
    assert_eq!(value["type"], "result");
    assert_eq!(value["result"], "one");
    assert_eq!(value["is_error"], false);

    let output = command(&workspace, &config_dir)
        .args(["--output-format", "stream-json", "--prompt", "second"])
        .output()
        .await
        .unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    let lines: Vec<serde_json::Value> = stdout
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert!(lines.iter().any(|line| line["type"] == "system"));
    assert!(lines.iter().any(|line| line["type"] == "assistant_delta"));
    assert!(
        lines
            .iter()
            .any(|line| line["type"] == "result" && line["result"] == "two")
    );
}

#[tokio::test]
async fn config_show_exposes_separate_embeddings_endpoint_and_redacts_key() {
    let (_dir, workspace, config_dir) = make_env().unwrap();
    write_settings(
        &config_dir,
        "https://llm.example.invalid/v1/",
        r#""embeddingsBaseUrl": "https://embed.example.invalid/v1/",
      "embeddingsModel": "embed-1",
      "embeddingsApiKey": "super-secret-embed-key","#,
    )
    .unwrap();

    let output = command(&workspace, &config_dir)
        .args(["config", "show"])
        .output()
        .await
        .unwrap();
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(!stdout.contains("super-secret-embed-key"));
    let value: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let provider = &value["providers"]["default"];
    assert_eq!(provider["baseUrl"], "https://llm.example.invalid/v1/");
    assert_eq!(
        provider["embeddingsBaseUrl"],
        "https://embed.example.invalid/v1/"
    );
    assert_eq!(provider["embeddingsModel"], "embed-1");
    assert_eq!(provider["embeddingsApiKey"], "[REDACTED]");
}
