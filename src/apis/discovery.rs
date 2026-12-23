//! Explicit single-provider discovery. Output is a lead to check against the paper.
use super::{discovery_client, discovery_json, is_doi, SourceError};
use serde_json::{json, Value};

#[derive(
    Debug, Clone, Copy, PartialEq, serde::Deserialize, serde::Serialize, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Operation {
    /// Bohrium LKM: search extracted claims. input: query. May be charged.
    LkmClaims,
    /// Bohrium LKM: search whole reasoning chains. input: query. May be charged.
    LkmReasoning,
    /// Bohrium LKM: trace one conclusion to its premises. input: gcn_ claim ID. May be charged.
    LkmTrace,
    /// Bohrium LKM: reasoning graph of one paper. input: DOI or numeric LKM paper ID. May be charged.
    LkmGraph,
    /// ORKG: search structured comparisons. input: title words (title match only).
    OrkgSearch,
    /// ORKG: one comparison table. input: ORKG comparison ID.
    OrkgComparison,
    /// scite: supporting, contradicting and mentioning counts. input: DOI. No key needed.
    SciteTally,
    /// scite: citing papers with stance and section, no citation text. input: DOI.
    SciteCitations,
    /// Edison: start a literature synthesis job. input: question. Uses credits.
    EdisonLiterature,
    /// Edison: start a "has anyone done this" job. input: question. Uses credits.
    EdisonPrecedent,
    /// Edison: status and answer of an existing job. input: task ID.
    EdisonTask,
}
use Operation::*;

impl Operation {
    pub fn provider(self) -> &'static str {
        match self {
            LkmClaims | LkmReasoning | LkmTrace | LkmGraph => "lkm",
            OrkgSearch | OrkgComparison => "orkg",
            SciteTally | SciteCitations => "scite",
            EdisonLiterature | EdisonPrecedent | EdisonTask => "edison",
        }
    }

    pub fn may_charge(self) -> bool {
        self.provider() == "lkm" || matches!(self, EdisonLiterature | EdisonPrecedent)
    }

    fn evidence(self) -> &'static str {
        match self.provider() {
            "lkm" => "Machine-extracted claims, not quotations. Conditions or the DOI can be wrong. Scores rank relevance, not truth.",
            "orkg" => "Contributor-curated comparison, not primary evidence.",
            "scite" => "Machine-classified citation stance, not a verdict on the paper.",
            _ => "AI synthesis, not primary evidence. Check every cited paper.",
        }
    }

    fn base(self) -> &'static str {
        match self.provider() {
            "lkm" => "https://open.bohrium.com/openapi/v2/lkm",
            "orkg" => "https://orkg.org/api/comparisons",
            "scite" => "https://api.scite.ai",
            _ => "https://api.platform.edisonscientific.com",
        }
    }
}

pub async fn run(
    op: Operation,
    key: Option<&str>,
    input: &str,
    limit: u32,
    offset: u32,
) -> Result<Value, SourceError> {
    run_at(op.base(), op, key, input, limit, offset).await
}

async fn run_at(
    base: &str,
    op: Operation,
    key: Option<&str>,
    input: &str,
    limit: u32,
    offset: u32,
) -> Result<Value, SourceError> {
    let http = discovery_client()?;
    let bad = |what: &str| SourceError::Api(format!("input must be {what}"));
    let id_like = |s: &str| {
        !s.is_empty()
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
    };
    if matches!(op, SciteTally | SciteCitations) && !is_doi(input) {
        return Err(bad("a DOI such as 10.1038/nature12373"));
    }
    let need_key = || key.ok_or_else(|| SourceError::MissingKey(op.provider().into()));
    let page = json!({"query":input, "limit":limit, "offset":offset});
    let mut next_offset = None;
    let results = match op {
        LkmClaims | LkmReasoning | LkmTrace | LkmGraph => {
            let (request, list) = match op {
                LkmClaims => {
                    let mut body = page;
                    body["scopes"] = json!(["claim"]);
                    body["retrieval_mode"] = json!("hybrid");
                    (http.post(format!("{base}/search")).json(&body), "variables")
                }
                LkmReasoning => (
                    http.post(format!("{base}/reasoning/search")).json(&page),
                    "reasoning_chains",
                ),
                LkmTrace if input.starts_with("gcn_") && id_like(input) => (
                    http.get(format!("{base}/claims/{input}/reasoning"))
                        .query(&[("format", "graph")])
                        .query(&[("max_chains", limit)]),
                    "reasoning_chains",
                ),
                LkmTrace => return Err(bad("a gcn_ claim ID from an LKM result")),
                _ => {
                    let field = if is_doi(input) {
                        "doi"
                    } else if !input.is_empty() && input.chars().all(|c| c.is_ascii_digit()) {
                        "paper_id"
                    } else {
                        return Err(bad("a DOI or a numeric LKM paper ID"));
                    };
                    let body = json!({ field: input });
                    (
                        http.post(format!("{base}/papers/graph")).json(&body),
                        "items",
                    )
                }
            };
            let key = need_key()?;
            let mut body = discovery_json(request.bearer_auth(key), Some(key)).await?;
            if body["code"] != 0 {
                let why = if body["code"] == 2000 {
                    "credential rejected"
                } else {
                    "request refused"
                };
                return Err(SourceError::Api(format!(
                    "{why}, LKM code {}: {}",
                    body["code"], body["message"]
                )));
            }
            if !body["data"][list].is_array() {
                return Err(SourceError::Parse(format!("LKM response has no {list}")));
            }
            if body["data"]["has_more"] == true {
                next_offset = Some(offset + limit);
            }
            body["data"].take()
        }
        OrkgSearch | OrkgComparison => {
            let request = if op == OrkgSearch {
                if !offset.is_multiple_of(limit) {
                    return Err(SourceError::Api(
                        "ORKG offset must be a multiple of limit".into(),
                    ));
                }
                // ORKG ignores unknown parameters, so a wrong name returns everything.
                http.get(base)
                    .query(&[("title", input)])
                    .query(&[("size", limit), ("page", offset / limit)])
            } else if id_like(input) {
                http.get(format!("{base}/{input}/contents"))
            } else {
                return Err(bad("an ORKG comparison ID"));
            };
            let accept = "application/vnd.orkg.comparison.v3+json";
            let mut body = discovery_json(request.header("Accept", accept), None).await?;
            let link = |id: &str| format!("https://orkg.org/comparison/{id}");
            if op == OrkgComparison {
                if !body["titles"].is_array() || !body["values"].is_object() {
                    return Err(SourceError::Parse("Invalid ORKG comparison table".into()));
                }
                json!({"id":input, "url":link(input), "table":body})
            } else {
                let total = body["page"]["total_elements"].as_u64();
                next_offset = total
                    .filter(|t| *t > u64::from(offset + limit))
                    .map(|_| offset + limit);
                let hits = body["content"]
                    .as_array_mut()
                    .ok_or_else(|| SourceError::Parse("Missing ORKG content".into()))?;
                for hit in hits.iter_mut() {
                    let id = hit["id"]
                        .as_str()
                        .ok_or_else(|| SourceError::Parse("ORKG comparison without ID".into()))?;
                    hit["url"] = json!(link(id));
                }
                json!({"total":total, "comparisons":hits})
            }
        }
        SciteTally | SciteCitations => {
            let path: &[&str] = if op == SciteTally {
                &["tallies"]
            } else {
                &["api_partner", "citations", "citing"]
            };
            let mut url = reqwest::Url::parse(base).map_err(|_| bad("a valid URL"))?;
            if let Ok(mut segments) = url.path_segments_mut() {
                segments.extend(path).extend(input.split('/'));
            }
            if op == SciteTally {
                // Public endpoint, so the key is never sent.
                let body = discovery_json(http.get(url), None).await?;
                if !body["doi"]
                    .as_str()
                    .is_some_and(|d| d.eq_ignore_ascii_case(input))
                {
                    return Err(SourceError::Parse("scite answered for another DOI".into()));
                }
                body
            } else {
                let key = need_key()?;
                let request = http
                    .get(url)
                    .query(&[("limit", limit), ("offset", offset)])
                    .query(&[("papers", true)])
                    .bearer_auth(key);
                let body = discovery_json(request, Some(key)).await?;
                let citations = body["citations"]
                    .as_array()
                    .ok_or_else(|| SourceError::Parse("Missing scite citations".into()))?;
                // limit and offset count citing papers, not citation statements.
                next_offset = body["metadata"]["distinctSourceCount"]
                    .as_u64()
                    .filter(|n| *n > u64::from(offset + limit))
                    .map(|_| offset + limit);
                let rows = citations
                    .iter()
                    .map(|c| {
                        let source = c["source"].as_str().ok_or_else(|| {
                            SourceError::Parse("scite citation without source".into())
                        })?;
                        Ok(
                            json!({"id":c["id"], "source_doi":source, "target_doi":c["target"],
                            "source_url":format!("https://doi.org/{source}"),
                            "source_title":body["papers"][source]["title"], "stance":c["type"],
                            "confidence":c["typeConfidence"], "section":c["section"]}),
                        )
                    })
                    .collect::<Result<Vec<_>, SourceError>>()?;
                json!({"total_statements":body["metadata"]["totalCitationCount"],
                    "citing_papers":body["metadata"]["distinctSourceCount"], "citations":rows})
            }
        }
        EdisonLiterature | EdisonPrecedent | EdisonTask => {
            if op == EdisonTask && !id_like(input) {
                return Err(bad("an Edison task ID"));
            }
            let key = need_key()?;
            let login = http
                .post(format!("{base}/auth/login"))
                .json(&json!({ "api_key": key }));
            let login = discovery_json(login, None).await?;
            let token = login["access_token"]
                .as_str()
                .filter(|t| !t.is_empty())
                .ok_or_else(|| SourceError::Parse("Edison login returned no token".into()))?;
            if op == EdisonTask {
                edison_task(&http, base, token, input).await?
            } else {
                let name = if op == EdisonLiterature {
                    "job-futurehouse-paperqa3"
                } else {
                    "job-futurehouse-paperqa3-precedent"
                };
                let request = http
                    .post(format!("{base}/v0.1/crows"))
                    .bearer_auth(token)
                    .json(&json!({"name":name, "query":input}));
                let body = discovery_json(request, Some(token)).await.map_err(|e| {
                    SourceError::Api(format!(
                        "{e}. Check Edison before retrying, the job may exist"
                    ))
                })?;
                let id = body["trajectory_id"]
                    .as_str()
                    .ok_or_else(|| SourceError::Parse("Edison returned no task ID".into()))?;
                json!({"task_id":id, "status":"submitted", "next":"Call edison_task with this ID"})
            }
        }
    };
    Ok(
        json!({"provider":op.provider(), "operation":op, "evidence":op.evidence(),
        "results":results, "next_offset":next_offset}),
    )
}

async fn edison_task(
    http: &reqwest::Client,
    base: &str,
    token: &str,
    id: &str,
) -> Result<Value, SourceError> {
    let request = http
        .get(format!("{base}/v0.2/trajectories/{id}"))
        .query(&[("history", false), ("lite", false)])
        .bearer_auth(token);
    let task = discovery_json(request, Some(token)).await?;
    let status = task["status"]
        .as_str()
        .ok_or_else(|| SourceError::Parse("Edison task has no status".into()))?;
    let frame = &task["environment_frame"];
    let mut state = frame["state"].clone();
    // v0.2 keeps the state in object storage behind a presigned URL, often gzipped.
    if let (true, Some(url)) = (state.is_null(), frame["download_url"].as_str()) {
        if url.split(':').next() != base.split(':').next() {
            return Err(SourceError::Api("Edison state URL is not HTTPS".into()));
        }
        let raw = http
            .get(url)
            .send()
            .await?
            .error_for_status()?
            .bytes()
            .await?;
        let parsed = if raw.starts_with(&[0x1f, 0x8b]) {
            let cap = std::io::Read::take(flate2::read::GzDecoder::new(&raw[..]), 64 << 20);
            serde_json::from_reader(cap)
        } else {
            serde_json::from_slice(&raw)
        };
        state = parsed.map_err(|_| SourceError::Parse("Unreadable Edison state".into()))?;
    }
    let answer = &state["state"]["response"]["answer"];
    // The full record names users and accessors, so only these fields leave.
    Ok(
        json!({"task_id":id, "status":status, "job":task["crow"], "query":task["task"],
        "successful":answer["has_successful_answer"], "answer":answer["answer"],
        "formatted_answer":answer["formatted_answer"]}),
    )
}

#[cfg(test)]
mod tests {
    use super::super::fixture_server;
    use super::*;

    #[tokio::test]
    async fn lkm_keeps_ids_context_and_paging() {
        let (base, seen) = fixture_server(vec![
            ("POST /search ", r#"{"code":0,"data":{"variables":[{"id":"gcn_1","type":"claim","role":"conclusion","content":"X holds","score":0.4,"has_reasoning":true}],"papers":{"paper:9":{"doi":"10.1234/a"}},"has_more":true}}"#),
            ("POST /reasoning/search ", r#"{"code":0,"data":{"reasoning_chains":[],"has_more":false}}"#),
            ("GET /claims/gcn_1/reasoning?format=graph&max_chains=2 ", r#"{"code":0,"data":{"claim":{"id":"gcn_1"},"total_chains":0,"reasoning_chains":[]}}"#),
            (r#"{"doi":"10.1234/a"}"#, r#"{"code":0,"data":{"items":[{"graph":{"nodes":[],"edges":[]}}]}}"#),
            (r#"{"paper_id":"9"}"#, r#"{"code":0,"data":{}}"#),
        ])
        .await;
        let call = |op, input| run_at(&base, op, Some("k"), input, 2, 4);
        let found = call(LkmClaims, "x").await.unwrap();
        assert_eq!(found["results"]["variables"][0]["id"], "gcn_1");
        assert_eq!(found["results"]["papers"]["paper:9"]["doi"], "10.1234/a");
        assert_eq!(found["next_offset"], 6);
        assert!(found["evidence"]
            .as_str()
            .unwrap()
            .contains("not quotations"));
        let sent = seen.lock().unwrap()[0].clone();
        assert!(sent.contains("authorization: Bearer k") && sent.contains(r#""scopes":["claim"]"#));
        assert!(sent.contains(r#""offset":4"#) && sent.contains(r#""limit":2"#));
        assert!(call(LkmReasoning, "x").await.unwrap()["next_offset"].is_null());
        assert_eq!(
            call(LkmTrace, "gcn_1").await.unwrap()["results"]["total_chains"],
            0
        );
        call(LkmGraph, "10.1234/a").await.unwrap();
        let missing = call(LkmGraph, "9").await.unwrap_err().to_string();
        assert!(missing.contains("no items"), "{missing}");
    }

    #[tokio::test]
    async fn lkm_errors_inside_http_200_surface_without_the_key() {
        let (base, _) = fixture_server(vec![
            (
                "bad-key",
                r#"{"code":2000,"message":"key sk-test unknown"}"#,
            ),
            ("no-quota", r#"{"code":7002,"message":"insufficient"}"#),
        ])
        .await;
        for (input, expected) in [("bad-key", "credential rejected"), ("no-quota", "7002")] {
            let error = run_at(&base, LkmClaims, Some("sk-test"), input, 1, 0)
                .await
                .unwrap_err()
                .to_string();
            assert!(
                error.contains(expected) && !error.contains("sk-test"),
                "{error}"
            );
        }
    }

    #[tokio::test]
    async fn orkg_searches_by_title_and_links_records() {
        let (base, _) = fixture_server(vec![
            ("GET /?title=a+b&size=2&page=2 ", r#"{"content":[{"id":"R1","title":"A b","identifiers":{}}],"page":{"total_elements":7}}"#),
            ("GET /R1/contents ", r#"{"selected_paths":[],"titles":[{"id":"R2","label":"Paper"}],"subtitles":[],"values":{"P1":[{"values":[null],"children":{}}]}}"#),
        ])
        .await;
        let found = run_at(&base, OrkgSearch, None, "a b", 2, 4).await.unwrap();
        let hit = &found["results"]["comparisons"][0];
        assert_eq!(hit["url"], "https://orkg.org/comparison/R1");
        assert_eq!(found["next_offset"], 6);
        assert!(run_at(&base, OrkgSearch, None, "a b", 2, 3).await.is_err());
        let table = run_at(&base, OrkgComparison, None, "R1", 2, 0)
            .await
            .unwrap();
        assert!(table["results"]["table"]["values"]["P1"][0]["values"][0].is_null());
        for input in ["R9", "../papers"] {
            assert!(run_at(&base, OrkgComparison, None, input, 2, 0)
                .await
                .is_err());
        }
    }

    #[tokio::test]
    async fn scite_keeps_contradictions_and_checks_the_doi() {
        let (base, seen) = fixture_server(vec![
            ("GET /tallies/10.1234/a%3Fb ", r#"{"doi":"10.1234/A?b","total":3,"supporting":1,"contradicting":1,"mentioning":1,"unclassified":0}"#),
            ("GET /tallies/10.1234/wrong ", r#"{"doi":"10.1234/other","total":3}"#),
            ("GET /api_partner/citations/citing/10.1234/a?limit=1&offset=1&papers=true ", r#"{"metadata":{"totalCitationCount":5,"distinctSourceCount":3},"citations":[
                {"id":1,"source":"10.1/s","target":"10.1234/a","type":"supporting","section":"results"},
                {"id":2,"source":"10.1/s","target":"10.1234/a","type":"contradicting","typeConfidence":0.9}],
                "papers":{"10.1/s":{"doi":"10.1/s","title":"S"}}}"#),
        ])
        .await;
        let tally = run_at(&base, SciteTally, Some("k"), "10.1234/a?b", 1, 0)
            .await
            .unwrap();
        assert_eq!(tally["results"]["contradicting"], 1);
        assert!(!seen.lock().unwrap()[0].contains("authorization"));
        let wrong = run_at(&base, SciteTally, None, "10.1234/wrong", 1, 0).await;
        assert!(wrong.unwrap_err().to_string().contains("another DOI"));
        let absent = run_at(&base, SciteTally, None, "10.1234/absent", 1, 0).await;
        assert!(absent.unwrap_err().to_string().contains("no record"));
        let found = run_at(&base, SciteCitations, Some("k"), "10.1234/a", 1, 1)
            .await
            .unwrap();
        let rows = &found["results"]["citations"];
        assert_eq!(
            (&rows[0]["stance"], &rows[1]["stance"]),
            (&json!("supporting"), &json!("contradicting"))
        );
        assert_eq!(rows[1]["source_title"], "S");
        assert!(rows[1]["section"].is_null());
        assert_eq!(found["next_offset"], 2);
    }

    #[tokio::test]
    async fn edison_submits_once_and_returns_only_the_answer() {
        let (base, seen) = fixture_server(vec![
            ("POST /auth/login ", r#"{"access_token":"jwt"}"#),
            ("POST /v0.1/crows ", r#"{"trajectory_id":"t-1"}"#),
            ("GET /v0.2/trajectories/t-1?", r#"{"status":"success","crow":"job-futurehouse-paperqa3","task":"q","user":"someone@example.org","environment_frame":{"state":{"state":{"response":{"answer":{"answer":"A","formatted_answer":"A [1]","has_successful_answer":true}}}}}}"#),
            ("GET /v0.2/trajectories/t-2?", r#"{"status":"in progress","crow":"job-futurehouse-paperqa3","task":"q"}"#),
            ("GET /v0.2/trajectories/t-3?", r#"{"status":"success","environment_frame":{"state":null,"download_url":"ftp://x/y"}}"#),
        ])
        .await;
        let call = |op, input| run_at(&base, op, Some("sk-test"), input, 1, 0);
        let job = call(EdisonPrecedent, "q").await.unwrap();
        assert_eq!(job["results"]["task_id"], "t-1");
        let sent = seen.lock().unwrap()[1].clone();
        assert!(sent.contains("authorization: Bearer jwt") && sent.contains("paperqa3-precedent"));
        assert!(!sent.contains("sk-test"));
        let done = call(EdisonTask, "t-1").await.unwrap();
        assert_eq!(done["results"]["formatted_answer"], "A [1]");
        assert!(!done.to_string().contains("someone@"));
        let pending = call(EdisonTask, "t-2").await.unwrap();
        assert_eq!(pending["results"]["status"], "in progress");
        assert!(pending["results"]["answer"].is_null());
        assert!(call(EdisonTask, "t-3")
            .await
            .unwrap_err()
            .to_string()
            .contains("not HTTPS"));
    }

    #[tokio::test]
    async fn edison_reads_gzipped_state_without_the_token() {
        use std::io::Write;
        let state = br#"{"state":{"response":{"answer":{"answer":"A"}}}}"#;
        let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gzip.write_all(state).unwrap();
        let gzip = gzip.finish().unwrap();
        let store = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = store.local_addr().unwrap();
        let served = tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let (mut sock, _) = store.accept().await.unwrap();
            let mut buf = vec![0; 4096];
            let n = sock.read(&mut buf).await.unwrap();
            let head = format!(
                "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                gzip.len()
            );
            sock.write_all(head.as_bytes()).await.unwrap();
            sock.write_all(&gzip).await.unwrap();
            String::from_utf8_lossy(&buf[..n]).to_string()
        });
        let task = format!(
            r#"{{"status":"success","environment_frame":{{"state":null,"download_url":"http://{address}/s?sig=x"}}}}"#
        );
        let (base, _) = fixture_server(vec![
            ("POST /auth/login ", r#"{"access_token":"jwt"}"#),
            ("GET /v0.2/", Box::leak(task.into_boxed_str())),
        ])
        .await;
        let done = run_at(&base, EdisonTask, Some("k"), "t", 1, 0)
            .await
            .unwrap();
        assert_eq!(done["results"]["answer"], "A");
        assert!(!served.await.unwrap().contains("authorization"));
    }

    #[tokio::test]
    async fn bad_input_and_missing_keys_send_nothing() {
        let (base, seen) = fixture_server(vec![]).await;
        for (op, input, expected) in [
            (LkmClaims, "q", "Missing API key: lkm"),
            (LkmTrace, "gcn_1/../x", "gcn_"),
            (LkmGraph, "10.bad/x", "a DOI or"),
            (SciteTally, "10.1234/a b", "a DOI"),
            (SciteCitations, "10.1234/a", "Missing API key: scite"),
            (EdisonLiterature, "q", "Missing API key: edison"),
            (EdisonTask, "a/b", "task ID"),
        ] {
            let error = run_at(&base, op, None, input, 1, 0)
                .await
                .unwrap_err()
                .to_string();
            assert!(error.contains(expected), "{error}");
        }
        assert!(seen.lock().unwrap().is_empty());
    }
}
