use crate::apis::{normalize_date_string, PaperResult, PaperSource, SearchOptions, SearchSort};
use chrono::{Datelike, NaiveDate, Utc};
use std::collections::HashMap;
use std::sync::Arc;

const RRF_K: f32 = 60.0;
const HYBRID_TAU_DAYS: f32 = 30.0;

#[derive(Debug)]
struct AggregatedPaper {
    canonical: PaperResult,
    relevance_score: f32,
    citation_count: u32,
    ranking_date: Option<NaiveDate>,
}

/// Sources whose failures are returned to the caller, not only logged.
pub const REPORTED: [&str; 2] = ["openaire", "elicit"];

/// What to tell a caller that names a reported source which is not running.
pub fn disabled(name: &str, sources: &[Arc<dyn PaperSource>]) -> Option<String> {
    let name = name.to_lowercase();
    (REPORTED.contains(&name.as_str()) && !sources.iter().any(|s| s.name() == name))
        .then(|| format!("{name}: disabled or missing its API key, see list_sources"))
}

/// Perform federated search across multiple sources in parallel,
/// deduplicate by DOI and title similarity, and rank. Also returns the failures of
/// reported sources, so that "unavailable" is not mistaken for "no matches".
pub async fn federated_search(
    sources: &[Arc<dyn PaperSource>],
    query: &str,
    max_results: u32,
    source_filter: Option<&[String]>,
    options: &SearchOptions,
) -> (Vec<PaperResult>, Vec<String>) {
    let mut failures: Vec<String> = source_filter
        .unwrap_or_default()
        .iter()
        .filter_map(|name| disabled(name, sources))
        .collect();
    let active_sources: Vec<_> = sources
        .iter()
        .filter(|s| {
            source_filter
                .map(|f| f.iter().any(|name| name.eq_ignore_ascii_case(s.name())))
                // Dataset records and Elicit's paid plan only on request
                .unwrap_or(!matches!(s.name(), "datacite" | "elicit"))
        })
        .collect();

    if active_sources.is_empty() {
        return (Vec::new(), failures);
    }

    let per_source = (max_results * 3 / active_sources.len() as u32).max(10);
    let futures: Vec<_> = active_sources
        .iter()
        .map(|source| {
            let source = Arc::clone(source);
            let query = query.to_string();
            let options = options.clone();
            // Elicit caps results by plan, so ask for no more than the caller did.
            let wanted = if source.name() == "elicit" {
                max_results
            } else {
                per_source
            };
            tokio::spawn(async move { source.search(&query, wanted, &options).await })
        })
        .collect();

    let mut all_results = Vec::new();
    for (handle, source) in futures.into_iter().zip(&active_sources) {
        match handle.await {
            Ok(Ok(results)) => all_results.push(results),
            Ok(Err(e)) => {
                tracing::warn!("Source search failed: {}", e);
                if REPORTED.contains(&source.name()) {
                    failures.push(format!("{}: {e}", source.name()));
                }
            }
            Err(e) => tracing::warn!("Source task panicked: {}", e),
        }
    }

    let papers = deduplicate_and_rank(all_results, max_results as usize, options);
    (papers, failures)
}

fn deduplicate_and_rank(
    source_results: Vec<Vec<PaperResult>>,
    limit: usize,
    options: &SearchOptions,
) -> Vec<PaperResult> {
    if source_results.is_empty() {
        return Vec::new();
    }

    let mut grouped: HashMap<String, AggregatedPaper> = HashMap::new();

    for results in source_results {
        for (rank, mut paper) in results.into_iter().enumerate() {
            normalize_paper_dates(&mut paper);
            let key = dedupe_key(&paper);
            let ranking_date = parse_rank_date(&paper);
            let entry = grouped.entry(key).or_insert_with(|| AggregatedPaper {
                citation_count: paper.citation_count.unwrap_or(0),
                ranking_date,
                relevance_score: 0.0,
                canonical: paper.clone(),
            });

            entry.relevance_score += reciprocal_rank(rank);
            entry.citation_count = entry
                .citation_count
                .max(paper.citation_count.unwrap_or_default());
            entry.ranking_date = choose_ranking_date(entry.ranking_date, ranking_date);

            if metadata_score(&paper) > metadata_score(&entry.canonical) {
                entry.canonical = paper;
            }
        }
    }

    let mut deduped: Vec<AggregatedPaper> = grouped
        .into_values()
        .filter_map(|mut item| {
            item.ranking_date =
                choose_ranking_date(item.ranking_date, parse_rank_date(&item.canonical));
            if !matches_date_filter(item.ranking_date, options) {
                return None;
            }

            if let Some(date) = item.ranking_date {
                let normalized = date.format("%Y-%m-%d").to_string();
                item.canonical.published_at = Some(normalized.clone());
                item.canonical.ranking_date = Some(normalized);
                if item.canonical.year.is_none() {
                    item.canonical.year = Some(date.year() as u32);
                }
            }

            Some(item)
        })
        .collect();

    sort_results(&mut deduped, options);
    deduped
        .into_iter()
        .take(limit)
        .map(|item| item.canonical)
        .collect()
}

fn reciprocal_rank(rank: usize) -> f32 {
    1.0 / (RRF_K + rank as f32 + 1.0)
}

fn dedupe_key(paper: &PaperResult) -> String {
    if let Some(ref doi) = paper.doi {
        format!("doi:{}", doi.to_lowercase())
    } else if let Some(ref arxiv_id) = paper.arxiv_id {
        let id = arxiv_id.to_lowercase();
        let id = id.strip_prefix("arxiv:").unwrap_or(&id);
        let id = match id.rsplit_once('v') {
            Some((base, v)) if !v.is_empty() && v.chars().all(|c| c.is_ascii_digit()) => base,
            _ => id,
        };
        format!("arxiv:{}", id)
    } else {
        format!("title:{}", normalize_title(&paper.title))
    }
}

fn metadata_score(p: &PaperResult) -> u32 {
    let mut score = 0u32;
    if !p.title.is_empty() {
        score += 1;
    }
    if !p.authors.is_empty() {
        score += 1;
    }
    if p.abstract_text.is_some() {
        score += 2;
    }
    if p.year.is_some() {
        score += 1;
    }
    if p.published_at.is_some() {
        score += 1;
    }
    if p.doi.is_some() {
        score += 2;
    }
    if p.citation_count.is_some() {
        score += 1;
    }
    if p.pdf_url.is_some() {
        score += 1;
    }
    score
}

fn normalize_title(title: &str) -> String {
    title
        .to_lowercase()
        .chars()
        .filter(|c| c.is_alphanumeric() || c.is_whitespace())
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn normalize_paper_dates(paper: &mut PaperResult) {
    if let Some(date) = paper
        .published_at
        .as_deref()
        .and_then(normalize_date_string)
        .or_else(|| {
            paper.year.and_then(|year| {
                NaiveDate::from_ymd_opt(year as i32, 1, 1).map(|d| d.format("%Y-%m-%d").to_string())
            })
        })
    {
        paper.published_at = Some(date.clone());
        paper.ranking_date = Some(date);
    } else {
        paper.ranking_date = None;
    }
}

fn parse_rank_date(paper: &PaperResult) -> Option<NaiveDate> {
    paper
        .ranking_date
        .as_deref()
        .or(paper.published_at.as_deref())
        .and_then(normalize_date_string)
        .and_then(|s| NaiveDate::parse_from_str(&s, "%Y-%m-%d").ok())
        .or_else(|| {
            paper
                .year
                .and_then(|year| NaiveDate::from_ymd_opt(year as i32, 1, 1))
        })
}

fn choose_ranking_date(a: Option<NaiveDate>, b: Option<NaiveDate>) -> Option<NaiveDate> {
    match (a, b) {
        (Some(left), Some(right)) => Some(left.min(right)),
        (Some(left), None) => Some(left),
        (None, Some(right)) => Some(right),
        (None, None) => None,
    }
}

fn matches_date_filter(date: Option<NaiveDate>, options: &SearchOptions) -> bool {
    if options.date_from.is_none() && options.date_to.is_none() {
        return true;
    }
    let Some(date) = date else {
        return false;
    };
    if let Some(from) = options.date_from {
        if date < from {
            return false;
        }
    }
    if let Some(to) = options.date_to {
        if date > to {
            return false;
        }
    }
    true
}

fn sort_results(results: &mut [AggregatedPaper], options: &SearchOptions) {
    let today = Utc::now().date_naive();
    let max_relevance = results
        .iter()
        .map(|item| item.relevance_score)
        .fold(0.0_f32, f32::max)
        .max(1.0);

    results.sort_by(|a, b| match options.sort {
        SearchSort::Relevance => b
            .relevance_score
            .partial_cmp(&a.relevance_score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| b.citation_count.cmp(&a.citation_count))
            .then_with(|| b.ranking_date.cmp(&a.ranking_date)),
        SearchSort::DateDesc => b
            .ranking_date
            .cmp(&a.ranking_date)
            .then_with(|| {
                b.relevance_score
                    .partial_cmp(&a.relevance_score)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .then_with(|| b.citation_count.cmp(&a.citation_count)),
        SearchSort::DateAsc => a
            .ranking_date
            .cmp(&b.ranking_date)
            .then_with(|| {
                b.relevance_score
                    .partial_cmp(&a.relevance_score)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .then_with(|| b.citation_count.cmp(&a.citation_count)),
        SearchSort::Hybrid => hybrid_score(b, today, max_relevance)
            .partial_cmp(&hybrid_score(a, today, max_relevance))
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| b.ranking_date.cmp(&a.ranking_date))
            .then_with(|| b.citation_count.cmp(&a.citation_count)),
    });
}

fn hybrid_score(item: &AggregatedPaper, today: NaiveDate, max_relevance: f32) -> f32 {
    let relevance = item.relevance_score / max_relevance;
    let freshness = item
        .ranking_date
        .map(|date| {
            let age_days = (today - date).num_days().max(0) as f32;
            (-age_days / HYBRID_TAU_DAYS).exp()
        })
        .unwrap_or(0.0);
    0.7 * relevance + 0.3 * freshness
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paper(
        id: &str,
        title: &str,
        doi: Option<&str>,
        citations: Option<u32>,
        published_at: Option<&str>,
    ) -> PaperResult {
        PaperResult {
            id: id.to_string(),
            title: title.to_string(),
            authors: vec![],
            abstract_text: None,
            year: published_at
                .and_then(|s| s.get(..4))
                .and_then(|y| y.parse().ok()),
            source: "test".to_string(),
            doi: doi.map(|s| s.to_string()),
            arxiv_id: None,
            url: "".to_string(),
            pdf_url: None,
            citation_count: citations,
            published_at: published_at.map(|s| s.to_string()),
            ranking_date: None,
        }
    }

    struct Stub(&'static str, Option<PaperResult>);

    #[async_trait::async_trait]
    impl PaperSource for Stub {
        fn name(&self) -> &str {
            self.0
        }
        async fn search(
            &self,
            _: &str,
            wanted: u32,
            _: &SearchOptions,
        ) -> Result<Vec<PaperResult>, crate::apis::SourceError> {
            let down = || crate::apis::SourceError::Api("down".into());
            let mut found = self.1.clone().ok_or_else(down)?;
            found.citation_count = Some(wanted);
            Ok(vec![found])
        }
        async fn get_paper(
            &self,
            _: &str,
        ) -> Result<Option<PaperResult>, crate::apis::SourceError> {
            Ok(None)
        }
    }

    #[tokio::test]
    async fn partial_outage_is_reported_beside_the_results() {
        let hit = paper("arxiv:1", "Paper A", None, None, None);
        let sources: Vec<Arc<dyn PaperSource>> = vec![
            Arc::new(Stub("arxiv", Some(hit))),
            Arc::new(Stub("crossref", None)),
            Arc::new(Stub("openaire", None)),
        ];
        let (results, failures) =
            federated_search(&sources, "x", 5, None, &SearchOptions::default()).await;
        assert_eq!(results.len(), 1);
        assert_eq!(failures, ["openaire: API error: down"]);
    }

    #[tokio::test]
    async fn elicit_is_asked_for_no_more_than_the_caller_wants() {
        for (name, wanted) in [("elicit", 2), ("arxiv", 10)] {
            let hit = paper("x:1", "Paper A", None, None, None);
            let sources: Vec<Arc<dyn PaperSource>> = vec![Arc::new(Stub(name, Some(hit)))];
            let named = [name.to_string()];
            let options = SearchOptions::default();
            let (found, _) = federated_search(&sources, "x", 2, Some(&named), &options).await;
            assert_eq!(found[0].citation_count, Some(wanted), "{name}");
        }
    }

    #[tokio::test]
    async fn test_datacite_and_elicit_are_skipped_unless_named() {
        let sources: Vec<Arc<dyn PaperSource>> = vec![
            Arc::new(crate::apis::datacite::DataCiteClient::new()),
            Arc::new(crate::apis::elicit::ElicitClient::new("k".into())),
        ];
        // No active source, so this returns without touching the network.
        let (results, failures) =
            federated_search(&sources, "yeast", 5, None, &SearchOptions::default()).await;
        assert!(results.is_empty() && failures.is_empty());
    }

    #[test]
    fn test_dedup_by_doi_keeps_earliest_ranking_date() {
        let results = vec![vec![
            paper(
                "s2:1",
                "Paper A",
                Some("10.1234/a"),
                Some(10),
                Some("2024-03-15"),
            ),
            paper(
                "arxiv:1",
                "Paper A",
                Some("10.1234/a"),
                None,
                Some("2024-02-01"),
            ),
        ]];
        let deduped = deduplicate_and_rank(results, 10, &SearchOptions::default());
        assert_eq!(deduped.len(), 1);
        assert_eq!(deduped[0].ranking_date.as_deref(), Some("2024-02-01"));
    }

    #[test]
    fn test_dedup_by_unversioned_arxiv_id_without_doi() {
        let mut hexagon = paper("hexagon:2610.99999", "Title A", None, None, None);
        hexagon.arxiv_id = Some("2610.13100".to_string());
        let mut arxiv = paper("arxiv:2610.13100v2", "Title B", None, None, None);
        arxiv.arxiv_id = Some("2610.13100v2".to_string());
        let mut other = paper("arxiv:2610.13101", "Title C", None, None, None);
        other.arxiv_id = Some("2610.13101".to_string());
        let results = vec![vec![hexagon, arxiv, other]];
        let deduped = deduplicate_and_rank(results, 10, &SearchOptions::default());
        assert_eq!(deduped.len(), 2);
    }

    #[test]
    fn test_relevance_prefers_higher_source_rank() {
        let results = vec![vec![
            paper("a", "Most Relevant", None, Some(1), Some("2024-01-01")),
            paper("b", "Less Relevant", None, Some(100), Some("2024-01-02")),
        ]];
        let ranked = deduplicate_and_rank(results, 10, &SearchOptions::default());
        assert_eq!(ranked[0].id, "a");
    }

    #[test]
    fn test_date_filter_excludes_out_of_range_items() {
        let results = vec![vec![
            paper("a", "Older", None, None, Some("2024-01-01")),
            paper("b", "Newer", None, None, Some("2024-02-01")),
        ]];
        let ranked = deduplicate_and_rank(
            results,
            10,
            &SearchOptions {
                sort: SearchSort::Relevance,
                date_from: Some(NaiveDate::from_ymd_opt(2024, 1, 15).unwrap()),
                date_to: Some(NaiveDate::from_ymd_opt(2024, 12, 31).unwrap()),
            },
        );
        assert_eq!(ranked.len(), 1);
        assert_eq!(ranked[0].id, "b");
    }

    #[test]
    fn test_date_desc_sorting() {
        let results = vec![vec![
            paper("a", "Older", None, None, Some("2024-01-01")),
            paper("b", "Newest", None, None, Some("2024-03-01")),
            paper("c", "Middle", None, None, Some("2024-02-01")),
        ]];
        let ranked = deduplicate_and_rank(
            results,
            10,
            &SearchOptions {
                sort: SearchSort::DateDesc,
                ..SearchOptions::default()
            },
        );
        assert_eq!(ranked[0].id, "b");
        assert_eq!(ranked[2].id, "a");
    }

    #[test]
    fn test_hybrid_prefers_recent_when_relevance_is_close() {
        let recent = AggregatedPaper {
            canonical: paper("recent", "Recent", None, None, Some("2024-03-01")),
            relevance_score: 0.015,
            citation_count: 0,
            ranking_date: Some(NaiveDate::from_ymd_opt(2024, 3, 1).unwrap()),
        };
        let old = AggregatedPaper {
            canonical: paper("old", "Old", None, None, Some("2023-01-01")),
            relevance_score: 0.016,
            citation_count: 0,
            ranking_date: Some(NaiveDate::from_ymd_opt(2023, 1, 1).unwrap()),
        };
        let today = NaiveDate::from_ymd_opt(2024, 3, 15).unwrap();
        assert!(hybrid_score(&recent, today, 0.016) > hybrid_score(&old, today, 0.016));
    }
}
