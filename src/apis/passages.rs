//! Passage retrieval only. A match is never used as a paper abstract.
use super::SourceError;
use serde_json::{json, Value};
use std::time::Duration;

pub async fn openscholar(port: u16, query: &str, limit: usize) -> Result<Vec<Value>, SourceError> {
    // The operator owns this local peS2o server. Never forward a query through
    // an environment proxy or a redirect, or let a tool argument select a URL.
    let response = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(30))
        .build()?
        .post(format!("http://127.0.0.1:{port}/search"))
        .json(&json!({"domains":"pes2o", "query":query, "n_docs":limit}))
        .send()
        .await?
        .error_for_status()?;
    if !response.status().is_success() {
        return Err(SourceError::Api(format!(
            "OpenScholar returned {}",
            response.status()
        )));
    }
    let body: Value = response.json().await?;
    if body["query"] != query {
        return Err(SourceError::Parse("OpenScholar query mismatch".into()));
    }
    let r = &body["results"];
    let (Some(ids), Some(texts), Some(scores)) = (
        r["pes2o IDs"].as_array(),
        r["passages"].as_array(),
        r["scores"].as_array(),
    ) else {
        return Err(SourceError::Parse("Invalid OpenScholar results".into()));
    };
    if ids.len() != texts.len() || scores.len() != texts.len() {
        return Err(SourceError::Parse("Unaligned OpenScholar results".into()));
    }
    (0..texts.len().min(limit))
        .map(|i| {
            check_hit(&ids[i], &texts[i])?;
            Ok(json!({"pes2o_id":ids[i], "text":texts[i], "score":scores[i]}))
        })
        .collect()
}

pub(super) fn check_hit(id: &Value, text: &Value) -> Result<(), SourceError> {
    let nonempty = |v: &Value| v.as_str().is_some_and(|s| !s.trim().is_empty());
    if (id.is_u64() || nonempty(id)) && nonempty(text) {
        Ok(())
    } else {
        Err(SourceError::Parse(
            "Passage missing source ID or text".into(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn local_search_preserves_alignment_and_checks_query() {
        let (base, _) = super::super::fixture_server(vec![("POST /search ", r#"{"query":"q","results":{"pes2o IDs":[51,"52"],"passages":["a","b"],"scores":["0.5","0.4"]}}"#)]).await;
        let port = reqwest::Url::parse(&base).unwrap().port().unwrap();
        let hits = openscholar(port, "q", 1).await.unwrap();
        assert_eq!(hits, [json!({"pes2o_id":51,"text":"a","score":"0.5"})]);
        assert!(openscholar(port, "other", 1).await.is_err());
    }

    #[tokio::test]
    async fn mismatched_arrays_are_not_zipped() {
        let (base, _) = super::super::fixture_server(vec![(
            "POST /search ",
            r#"{"query":"q","results":{"pes2o IDs":[1,2],"passages":["a"],"scores":[0.4]}}"#,
        )])
        .await;
        let port = reqwest::Url::parse(&base).unwrap().port().unwrap();
        assert!(openscholar(port, "q", 1).await.is_err());
    }
}
