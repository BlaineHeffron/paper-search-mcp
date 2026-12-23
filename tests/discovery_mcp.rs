//! Drives the built server over stdio. A dead proxy keeps every request offline.
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};

fn call(sources: Option<&str>, envs: &[(&str, &str)], requests: &[(&str, Value)]) -> Vec<Value> {
    let dir = tempfile::tempdir().unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_paper-search"));
    command
        .env_clear()
        .env("HOME", dir.path())
        .env("PAPER_SEARCH_DATA_DIR", dir.path().join("data"))
        .env("HTTPS_PROXY", "http://127.0.0.1:1")
        .envs(envs.iter().copied())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    if let Some(sources) = sources {
        command.env("PAPER_SEARCH_SOURCES", sources);
    }
    let mut child = command.spawn().unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut send = |message: Value| writeln!(stdin, "{message}").unwrap();
    let mut read = |id: usize| loop {
        let message: Value = serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap();
        if message["id"] == id {
            return message;
        }
    };
    send(
        json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":"2025-06-18",
        "capabilities":{},"clientInfo":{"name":"test","version":"0"}}}),
    );
    read(0);
    send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
    let mut replies = Vec::new();
    for (i, (method, params)) in requests.iter().enumerate() {
        send(json!({"jsonrpc":"2.0","id":i + 1,"method":method,"params":params}));
        replies.push(read(i + 1));
    }
    child.kill().unwrap();
    child.wait().unwrap();
    replies
}

fn tool(name: &str, arguments: Value) -> (&'static str, Value) {
    ("tools/call", json!({"name":name, "arguments":arguments}))
}

fn error(reply: &Value) -> &str {
    reply["error"]["message"]
        .as_str()
        .unwrap_or_else(|| panic!("{reply}"))
}

#[test]
fn discovery_is_listed_and_off_by_default() {
    let replies = call(
        None,
        &[],
        &[
            ("tools/list", json!({})),
            tool("list_sources", json!({})),
            tool("discover", json!({"operation":"orkg_search","input":"x"})),
            tool(
                "search_papers",
                json!({"query":"x","sources":["openaire","Elicit"]}),
            ),
            tool("get_paper", json!({"id":"openaire:x"})),
            tool("index_paper", json!({"id":"elicit:x"})),
        ],
    );
    let tools = replies[0]["result"]["tools"].as_array().unwrap();
    let discover = tools.iter().find(|t| t["name"] == "discover").unwrap();
    for operation in [
        "lkm_trace",
        "orkg_comparison",
        "scite_citations",
        "edison_task",
    ] {
        assert!(discover.to_string().contains(operation), "{operation}");
    }
    let text = replies[1]["result"]["content"][0]["text"].as_str().unwrap();
    let statuses: Vec<Value> = serde_json::from_str(text).unwrap();
    for name in ["openaire", "elicit", "lkm", "orkg", "scite", "edison"] {
        let status = statuses.iter().find(|s| s["name"] == name).unwrap();
        assert_eq!(status["enabled"], false, "{name}");
    }
    assert!(error(&replies[2]).contains("orkg is disabled"));
    assert!(error(&replies[3]).contains("openaire: disabled"));
    assert!(error(&replies[3]).contains("elicit: disabled"));
    assert!(error(&replies[4]).contains("openaire: disabled"));
    assert!(error(&replies[5]).contains("elicit: disabled"));
}

#[test]
fn enabled_providers_report_cost_keys_and_outages() {
    let key = "sk-never-print";
    let replies = call(
        Some("openaire,elicit,lkm,scite,edison"),
        &[("ELICIT_API_KEY", key), ("BOHR_ACCESS_KEY", key)],
        &[
            tool("discover", json!({"operation":"lkm_claims","input":"x"})),
            tool(
                "discover",
                json!({"operation":"edison_literature","input":"x"}),
            ),
            tool(
                "discover",
                json!({"operation":"edison_literature","input":"x","confirm_charge":true}),
            ),
            tool(
                "discover",
                json!({"operation":"scite_tally","input":"10.1234/a","limit":101}),
            ),
            tool(
                "discover",
                json!({"operation":"lkm_claims","input":"x","confirm_charge":true}),
            ),
            tool("search_papers", json!({"query":"x"})),
            tool("search_papers", json!({"query":"x","sources":["elicit"]})),
            tool("get_paper", json!({"id":"openaire:x"})),
            tool("index_paper", json!({"id":"openaire:x"})),
            tool("index_from_query", json!({"query":"x","source":"openaire"})),
        ],
    );
    let expected = [
        "nothing was sent",
        "nothing was sent",
        "Missing API key: edison",
        "limit 1 to 100",
        "lkm: HTTP request failed",
        "openaire: HTTP request failed",
        "elicit: HTTP request failed",
        "openaire: HTTP request failed",
        "openaire: HTTP request failed",
        "openaire: HTTP request failed",
    ];
    for (reply, expected) in replies.iter().zip(expected) {
        assert!(error(reply).contains(expected), "{reply}");
        assert!(!reply.to_string().contains(key));
    }
    assert!(
        !error(&replies[5]).contains("elicit"),
        "Elicit runs only when named"
    );
}

#[test]
fn passages_check_source_bounds_and_configuration() {
    let passages = |arguments| tool("search_passages", arguments);
    let replies = call(
        None,
        &[],
        &[
            ("tools/list", json!({})),
            passages(json!({"query":"x","source":"openscholar"})),
            passages(json!({"query":"x","source":"arxiv"})),
            passages(json!({"query":" ","source":"semantic_scholar"})),
            passages(json!({"query":"x","source":"semantic_scholar","max_results":0})),
            passages(json!({"query":"x","source":"semantic_scholar","max_results":21})),
            passages(json!({"query":"x","source":"semantic_scholar"})),
        ],
    );
    assert!(replies[0].to_string().contains("search_passages"));
    for (reply, expected) in replies[1..].iter().zip([
        "Set PAPER_SEARCH_OPENSCHOLAR_PORT",
        "Choose openscholar or semantic_scholar",
        "1 to 20 results",
        "1 to 20 results",
        "1 to 20 results",
        "semantic_scholar: HTTP request failed",
    ]) {
        assert!(error(reply).contains(expected), "{reply}");
    }

    let replies = call(
        Some("openscholar,elicit,scite"),
        &[("PAPER_SEARCH_OPENSCHOLAR_PORT", "1")],
        &[
            passages(json!({"query":"x","source":"openscholar"})),
            passages(json!({"query":"x","source":"semantic_scholar"})),
            tool("search_papers", json!({"query":"x","sources":["elicit"]})),
            tool(
                "discover",
                json!({"operation":"scite_tally","input":"10.1234/a","limit":0}),
            ),
            tool("discover", json!({"operation":"scite_tally","input":" "})),
            tool(
                "discover",
                json!({"operation":"scite_tally","input":"10.1234/a","offset":1}),
            ),
            tool("list_sources", json!({})),
        ],
    );
    for (reply, expected) in replies.iter().zip([
        "openscholar: HTTP request failed",
        "Source disabled by PAPER_SEARCH_SOURCES",
        "elicit: disabled or missing its API key",
        "limit 1 to 100",
        "nonempty input",
        "no pages",
    ]) {
        assert!(error(reply).contains(expected), "{reply}");
    }
    assert!(replies[6].to_string().contains("Needs ELICIT_API_KEY"));
}
