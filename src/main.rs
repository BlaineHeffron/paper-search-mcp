use rmcp::{
    handler::server::tool::ToolRouter, handler::server::wrapper::Parameters, model::*, tool,
    tool_handler, tool_router, transport::stdio, ErrorData as McpError, ServerHandler, ServiceExt,
};
use schemars::JsonSchema;
use serde::Deserialize;
use std::sync::Arc;
use tokio::sync::Mutex;
use tracing_subscriber::EnvFilter;

mod access;
mod apis;
mod config;
mod embed;
mod index;
mod institutional;
mod search;

use apis::PaperSource;
use apis::{SearchOptions, SearchSort};
use config::Config;
use embed::specter;
use index::LocalIndex;

// ── Parameter structs ───────────────────────────────────────────────────────

#[derive(Debug, Deserialize, JsonSchema)]
struct PassageParams {
    query: String,
    #[schemars(
        description = "Required provider: openscholar (local peS2o) or semantic_scholar (external)"
    )]
    source: String,
    #[schemars(description = "Passage count, 1 to 20 (default 5)")]
    max_results: Option<usize>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct DiscoverParams {
    operation: apis::discovery::Operation,
    #[schemars(description = "Query, DOI or ID, as the operation says")]
    input: String,
    #[schemars(description = "1 to 100 (default 10)")]
    limit: Option<u32>,
    #[schemars(
        description = "Pass next_offset from the previous page. Only searches and scite_citations have pages"
    )]
    offset: Option<u32>,
    #[schemars(
        description = "Must be true for LKM and for starting Edison jobs. Set it only after the user has accepted the cost"
    )]
    confirm_charge: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct SearchPapersParams {
    #[schemars(description = "Search query string")]
    query: String,
    #[schemars(
        description = "Filter to specific sources (e.g. [\"arxiv\", \"inspire\"]); [\"datacite\"] searches datasets"
    )]
    sources: Option<Vec<String>>,
    #[schemars(description = "Maximum results to return (default 10, max 100)")]
    max_results: Option<u32>,
    #[schemars(description = "Sort order: relevance (default), date_desc, date_asc, or hybrid")]
    sort: Option<String>,
    #[schemars(
        description = "Inclusive lower publication/submission date bound in YYYY-MM-DD format"
    )]
    date_from: Option<String>,
    #[schemars(
        description = "Inclusive upper publication/submission date bound in YYYY-MM-DD format"
    )]
    date_to: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct GetPaperParams {
    #[schemars(description = "Paper ID with prefix (arxiv:ID, doi:ID, inspire:ID, s2:ID, etc.)")]
    id: String,
    #[schemars(description = "Force a specific source to query")]
    source: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct RelationParams {
    #[schemars(description = "Paper ID to look up citations/references for")]
    id: String,
    #[schemars(description = "Specific source to query")]
    source: Option<String>,
    #[schemars(
        description = "Records to return, 1 to 10000 (default 25); pages through the source"
    )]
    limit: Option<u32>,
}

/// get_citations/get_references output: the answering source and its total ahead of the records.
#[derive(Default, serde::Serialize)]
struct RelationOutput {
    source: Option<String>,
    #[serde(flatten)]
    relations: apis::Relations,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    errors: Vec<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct CitationParams {
    #[serde(flatten)]
    relation: RelationParams,
    #[schemars(
        description = "More paper IDs; return only works citing id and every one of these (OpenAlex only)"
    )]
    also_cites: Option<Vec<String>>,
    #[schemars(
        description = "Text query the citing works must match, applied by the source (OpenAlex only)"
    )]
    query: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct SearchLocalParams {
    #[schemars(description = "Search query")]
    query: String,
    #[schemars(description = "Search mode: 'hybrid' (default), 'keyword', 'vector'")]
    mode: Option<String>,
    #[schemars(description = "Maximum results (default 10, max 100)")]
    limit: Option<u32>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct SearchSimilarParams {
    #[schemars(description = "Query text to find similar papers")]
    query: String,
    #[schemars(description = "Maximum results (default 10, max 100)")]
    limit: Option<u32>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct IndexPaperParams {
    #[schemars(description = "Paper ID to fetch and index")]
    id: String,
    #[schemars(description = "Source to fetch from")]
    source: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct IndexFromQueryParams {
    #[schemars(description = "Search query to find papers to index")]
    query: String,
    #[schemars(description = "Source to search")]
    source: Option<String>,
    #[schemars(description = "Maximum papers to index (default 10, max 50)")]
    max_results: Option<u32>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct GetPdfUrlParams {
    #[schemars(description = "DOI of the paper")]
    doi: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct GetInstitutionalAccessUrlParams {
    #[schemars(
        description = "DOI to route through the configured institution. Supply either doi or url, not both."
    )]
    doi: Option<String>,
    #[schemars(
        description = "Publisher or resolver URL to route through the configured institution. Supply either doi or url, not both."
    )]
    url: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct StartInstitutionalSessionParams {
    #[schemars(
        description = "DOI whose institutional browser login flow should be prepared. Supply either doi or url, not both."
    )]
    doi: Option<String>,
    #[schemars(
        description = "HTTPS publisher URL whose institutional browser login flow should be prepared. Supply either doi or url, not both."
    )]
    url: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct CompleteInstitutionalSessionParams {
    #[schemars(
        description = "Non-secret request ID returned by start_institutional_session. Cookie contents must never be supplied as an argument."
    )]
    request_id: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct RetrieveInstitutionalPdfParams {
    #[schemars(description = "HTTPS URL for the one explicitly requested paper")]
    url: String,
    #[schemars(description = "Optional DOI recorded in provenance and checked for open access")]
    doi: Option<String>,
    #[schemars(
        description = "Optional safe destination filename beneath the configured download root"
    )]
    filename: Option<String>,
    #[schemars(
        description = "Caller intent declaration. Must be true: the open-access path was checked and was unavailable. If a DOI and Unpaywall are configured, the server also checks and returns an OA URL instead."
    )]
    confirmed_open_access_unavailable: bool,
    #[schemars(
        description = "Caller intent declaration. Must be true: this individual retrieval is authorized by the user's institutional subscription and applicable terms. The server cannot verify license coverage."
    )]
    confirmed_authorized_access: bool,
}

// ── Server ──────────────────────────────────────────────────────────────────

#[derive(Clone)]
pub struct PaperSearchServer {
    tool_router: ToolRouter<Self>,
    config: Arc<Config>,
    sources: Arc<Vec<Arc<dyn PaperSource>>>,
    local_index: Arc<Mutex<LocalIndex>>,
    unpaywall: Option<Arc<apis::unpaywall::UnpaywallClient>>,
    institutional_access: Option<Arc<access::InstitutionalAccess>>,
    institutional_sessions: Option<Arc<institutional::InstitutionalSessionManager>>,
    institutional_retriever: Option<Arc<institutional::retrieval::InstitutionalRetriever>>,
    institutional_session_fallback_status: Arc<serde_json::Value>,
}

#[tool_router]
impl PaperSearchServer {
    pub async fn create() -> anyhow::Result<Self> {
        let config = Config::from_env();
        let sources = config.build_sources();
        let unpaywall = config.build_unpaywall().map(Arc::new);
        let institutional_access = config.build_institutional_access().map(Arc::new);
        let (institutional_sessions, institutional_session_fallback_status) =
            match config.try_build_institutional_session_manager() {
                Ok(Some(manager)) => (Some(Arc::new(manager)), serde_json::Value::Null),
                Ok(None) => (
                    None,
                    unavailable_session_status(
                        &config,
                        "not_configured",
                        "Institutional access is not configured.",
                    ),
                ),
                Err(error) => {
                    let state = match error {
                        institutional::SessionError::Store(
                            institutional::StoreError::InsecurePermissions,
                        ) => "insecure_permissions",
                        institutional::SessionError::Store(
                            institutional::StoreError::UnsafePath,
                        ) => "unsafe_storage_path",
                        _ => "unavailable",
                    };
                    let note = format!("Institutional session lifecycle unavailable: {error}");
                    tracing::warn!("{}", note);
                    (None, unavailable_session_status(&config, state, &note))
                }
            };
        let institutional_retriever = config.build_institutional_retriever().map(Arc::new);

        tracing::info!(
            "Initialized {} paper sources, data_dir={}",
            sources.len(),
            config.data_dir.display()
        );

        let local_index = LocalIndex::create_or_open(&config.data_dir).await?;

        Ok(Self {
            tool_router: Self::tool_router(),
            config: Arc::new(config),
            sources: Arc::new(sources),
            local_index: Arc::new(Mutex::new(local_index)),
            unpaywall,
            institutional_access,
            institutional_sessions,
            institutional_retriever,
            institutional_session_fallback_status: Arc::new(institutional_session_fallback_status),
        })
    }

    #[tool(
        description = "Search passages via a single explicit provider. Results are leads to verify against the source. No synthesis or indexing."
    )]
    async fn search_passages(
        &self,
        Parameters(params): Parameters<PassageParams>,
    ) -> Result<CallToolResult, McpError> {
        let query = params.query.trim();
        let limit = params.max_results.unwrap_or(5);
        let source = params.source.as_str();
        if query.is_empty() || !(1..=20).contains(&limit) {
            return Err(McpError::invalid_params(
                "Provide a nonempty query and 1 to 20 results",
                None,
            ));
        }
        if !self.config.should_enable_source(source) {
            return Err(McpError::invalid_params(
                "Source disabled by PAPER_SEARCH_SOURCES",
                None,
            ));
        }
        let hits = match source {
            "openscholar" => {
                let port = self.config.openscholar_port.ok_or_else(|| {
                    McpError::invalid_params(
                        "Set PAPER_SEARCH_OPENSCHOLAR_PORT for the local peS2o retriever",
                        None,
                    )
                })?;
                apis::passages::openscholar(port.get(), query, limit).await
            }
            "semantic_scholar" => {
                apis::semantic_scholar::SemanticScholarClient::new(
                    self.config.semantic_scholar_api_key.clone(),
                )
                .passages(query, limit)
                .await
            }
            _ => {
                return Err(McpError::invalid_params(
                    "Choose openscholar or semantic_scholar",
                    None,
                ))
            }
        }
        .map_err(|e| McpError::internal_error(format!("{source}: {e}"), None))?;
        json_result(&serde_json::json!({"source":source,"results":hits}))
    }

    #[tool(
        description = "Claims, reasoning graphs, structured comparisons, citation stance and literature synthesis from one opt-in provider: Bohrium LKM, ORKG, scite or Edison. Results are leads, labelled by evidence type. No fallback or indexing."
    )]
    async fn discover(
        &self,
        Parameters(params): Parameters<DiscoverParams>,
    ) -> Result<CallToolResult, McpError> {
        let op = params.operation;
        let provider = op.provider();
        let invalid = |message: String| Err(McpError::invalid_params(message, None));
        let (limit, offset) = (params.limit.unwrap_or(10), params.offset.unwrap_or(0));
        let input = params.input.trim();
        if input.is_empty() || !(1..=100).contains(&limit) {
            return invalid("Provide a nonempty input, limit 1 to 100".into());
        }
        if !self.config.should_enable_source(provider) {
            return invalid(format!(
                "{provider} is disabled, add it to PAPER_SEARCH_SOURCES"
            ));
        }
        if op.may_charge() && params.confirm_charge != Some(true) {
            return invalid(format!(
                "{provider} may charge for this call, nothing was sent. Ask the user, then set confirm_charge"
            ));
        }
        let key = self.config.discovery_key(provider);
        let found = apis::discovery::run(op, key, input, limit, offset)
            .await
            .map_err(|e| McpError::internal_error(format!("{provider}: {e}"), None))?;
        // Not pretty-printed, graphs and tables are large.
        Ok(CallToolResult::success(vec![ContentBlock::text(
            found.to_string(),
        )]))
    }

    #[tool(description = "List available paper sources and their status")]
    async fn list_sources(&self) -> Result<CallToolResult, McpError> {
        let statuses = self.config.source_status();
        let json = serde_json::to_string_pretty(&statuses)
            .map_err(|e| McpError::internal_error(format!("Serialization error: {}", e), None))?;
        Ok(CallToolResult::success(vec![ContentBlock::text(json)]))
    }

    #[tool(
        description = "Search papers across enabled sources with deduplication, date-aware filtering, and sorting. Supports sort=relevance|date_desc|date_asc|hybrid plus date_from/date_to in YYYY-MM-DD format."
    )]
    async fn search_papers(
        &self,
        Parameters(params): Parameters<SearchPapersParams>,
    ) -> Result<CallToolResult, McpError> {
        let max = params.max_results.unwrap_or(10).min(100);
        let sort = match params.sort.as_deref().unwrap_or("relevance") {
            "relevance" => SearchSort::Relevance,
            "date_desc" => SearchSort::DateDesc,
            "date_asc" => SearchSort::DateAsc,
            "hybrid" => SearchSort::Hybrid,
            other => {
                return Err(McpError::invalid_params(
                    format!(
                    "Invalid sort '{}'. Expected one of: relevance, date_desc, date_asc, hybrid",
                    other
                ),
                    None,
                ))
            }
        };
        let date_from = params
            .date_from
            .as_deref()
            .map(|value| chrono::NaiveDate::parse_from_str(value, "%Y-%m-%d"))
            .transpose()
            .map_err(|e| {
                McpError::invalid_params(
                    format!(
                        "Invalid date_from '{}': {}",
                        params.date_from.unwrap_or_default(),
                        e
                    ),
                    None,
                )
            })?;
        let date_to = params
            .date_to
            .as_deref()
            .map(|value| chrono::NaiveDate::parse_from_str(value, "%Y-%m-%d"))
            .transpose()
            .map_err(|e| {
                McpError::invalid_params(
                    format!(
                        "Invalid date_to '{}': {}",
                        params.date_to.unwrap_or_default(),
                        e
                    ),
                    None,
                )
            })?;

        if let (Some(from), Some(to)) = (date_from, date_to) {
            if from > to {
                return Err(McpError::invalid_params(
                    "date_from must be on or before date_to".to_string(),
                    None,
                ));
            }
        }

        let options = SearchOptions {
            sort,
            date_from,
            date_to,
        };
        let (results, failures) = search::federated_search(
            &self.sources,
            &params.query,
            max,
            params.sources.as_deref(),
            &options,
        )
        .await;

        if results.is_empty() && !failures.is_empty() {
            return Err(McpError::internal_error(failures.join("; "), None));
        }
        let mut found = json_result(&results)?;
        if !failures.is_empty() {
            let note = format!("Unavailable: {}", failures.join("; "));
            found.content.push(ContentBlock::text(note));
        }
        Ok(found)
    }

    #[tool(
        description = "Get full metadata for a paper by ID (arxiv:ID, doi:ID, inspire:ID, s2:ID, etc.)"
    )]
    async fn get_paper(
        &self,
        Parameters(params): Parameters<GetPaperParams>,
    ) -> Result<CallToolResult, McpError> {
        let id = &params.id;
        let target_source = params
            .source
            .as_deref()
            .or_else(|| source_from_prefixed_id(id));

        // Check local index first
        {
            let idx = self.local_index.lock().await;
            if let Ok(Some(paper)) = idx.get_paper(id).await {
                let json = serde_json::to_string_pretty(&paper)
                    .map_err(|e| McpError::internal_error(format!("{}", e), None))?;
                return Ok(CallToolResult::success(vec![ContentBlock::text(json)]));
            }
        }

        let mut failure = target_source.and_then(|t| search::disabled(t, &self.sources));
        for src in self.sources.iter() {
            if let Some(target) = target_source {
                if !src.name().eq_ignore_ascii_case(target) {
                    continue;
                }
            }
            match src.get_paper(id).await {
                Ok(Some(mut paper)) => {
                    let doi = id.strip_prefix("doi:").filter(|_| params.source.is_none());
                    if let (None, Some(doi)) = (&paper.abstract_text, doi) {
                        paper.abstract_text =
                            abstract_for_doi(&self.sources, src.name(), doi).await;
                    }
                    let json = serde_json::to_string_pretty(&paper)
                        .map_err(|e| McpError::internal_error(format!("{}", e), None))?;
                    return Ok(CallToolResult::success(vec![ContentBlock::text(json)]));
                }
                Ok(None) => continue,
                Err(e) => {
                    tracing::warn!("Source {} failed for get_paper: {}", src.name(), e);
                    if target_source.is_some() && search::REPORTED.contains(&src.name()) {
                        failure = Some(format!("{}: {e}", src.name()));
                    }
                    continue;
                }
            }
        }
        if let Some(failure) = failure {
            return Err(McpError::internal_error(failure, None));
        }

        Ok(CallToolResult::success(vec![ContentBlock::text(format!(
            "Paper not found: {}",
            id
        ))]))
    }

    #[tool(
        description = "Get papers that cite a given paper, with the source's total count. also_cites narrows to works citing all given papers; query filters them by text (both OpenAlex only)"
    )]
    async fn get_citations(
        &self,
        Parameters(params): Parameters<CitationParams>,
    ) -> Result<CallToolResult, McpError> {
        let also_cites = params.also_cites.unwrap_or_default();
        let mut p = params.relation;
        if !also_cites.is_empty() || params.query.is_some() {
            if p.source
                .as_deref()
                .is_some_and(|s| !s.eq_ignore_ascii_case("openalex"))
            {
                return Err(McpError::invalid_params(
                    "also_cites and query are only supported by source openalex".to_string(),
                    None,
                ));
            }
            p.source = Some("openalex".to_string());
        }
        let search = params.query.as_deref();
        json_result(&self.query_relation(&p, Some((&also_cites, search))).await)
    }

    #[tool(description = "Get papers referenced by a given paper, with the source's total count")]
    async fn get_references(
        &self,
        Parameters(params): Parameters<RelationParams>,
    ) -> Result<CallToolResult, McpError> {
        json_result(&self.query_relation(&params, None).await)
    }

    #[tool(
        description = "Search locally indexed papers using keyword, vector, or hybrid search. Mode: 'hybrid' (default), 'keyword', 'vector'"
    )]
    async fn search_local(
        &self,
        Parameters(params): Parameters<SearchLocalParams>,
    ) -> Result<CallToolResult, McpError> {
        let limit = params.limit.unwrap_or(10).min(100) as usize;
        let idx = self.local_index.lock().await;

        let mode_str = params.mode.as_deref().unwrap_or("hybrid");
        let embedding = specter::mock_embedding(&params.query);

        let search_mode = match mode_str {
            "keyword" => index::hybrid::SearchMode::KeywordOnly {
                query: &params.query,
            },
            "vector" => index::hybrid::SearchMode::VectorOnly {
                embedding: &embedding,
            },
            _ => index::hybrid::SearchMode::Hybrid {
                query: &params.query,
                embedding: &embedding,
            },
        };

        let scored = idx
            .search(search_mode, limit)
            .await
            .map_err(|e| McpError::internal_error(format!("Search failed: {}", e), None))?;

        let papers = index::hybrid::resolve_results(&idx.vector, &scored)
            .await
            .map_err(|e| {
                McpError::internal_error(format!("Failed to resolve results: {}", e), None)
            })?;

        let json = serde_json::to_string_pretty(&papers)
            .map_err(|e| McpError::internal_error(format!("{}", e), None))?;
        Ok(CallToolResult::success(vec![ContentBlock::text(json)]))
    }

    #[tool(
        description = "Search for semantically similar papers in the local index using SPECTER2 embeddings"
    )]
    async fn search_similar(
        &self,
        Parameters(params): Parameters<SearchSimilarParams>,
    ) -> Result<CallToolResult, McpError> {
        let limit = params.limit.unwrap_or(10).min(100) as usize;
        let idx = self.local_index.lock().await;
        let embedding = specter::mock_embedding(&params.query);

        let results = idx
            .vector
            .search_similar(&embedding, limit)
            .await
            .map_err(|e| McpError::internal_error(format!("Vector search failed: {}", e), None))?;

        let mut papers = Vec::new();
        for (id, _distance) in &results {
            if let Ok(Some(paper)) = idx.vector.get_paper(id).await {
                papers.push(paper);
            }
        }

        let json = serde_json::to_string_pretty(&papers)
            .map_err(|e| McpError::internal_error(format!("{}", e), None))?;
        Ok(CallToolResult::success(vec![ContentBlock::text(json)]))
    }

    #[tool(
        description = "Fetch a paper from an API source and add it to the local index with embedding"
    )]
    async fn index_paper(
        &self,
        Parameters(params): Parameters<IndexPaperParams>,
    ) -> Result<CallToolResult, McpError> {
        let mut paper = None;
        // Other prefixes keep asking every source.
        let target_source = params.source.as_deref().or_else(|| {
            source_from_prefixed_id(&params.id).filter(|s| search::REPORTED.contains(s))
        });
        let mut failure = target_source.and_then(|t| search::disabled(t, &self.sources));
        for src in self.sources.iter() {
            if let Some(target) = target_source {
                if !src.name().eq_ignore_ascii_case(target) {
                    continue;
                }
            }
            match src.get_paper(&params.id).await {
                Ok(Some(p)) => {
                    paper = Some(p);
                    break;
                }
                Ok(None) => continue,
                Err(e) => {
                    tracing::warn!("Source {} failed: {}", src.name(), e);
                    if target_source.is_some() && search::REPORTED.contains(&src.name()) {
                        failure = Some(format!("{}: {e}", src.name()));
                    }
                    continue;
                }
            }
        }

        let paper = paper.ok_or_else(|| {
            let why = failure.unwrap_or_else(|| format!("Paper not found: {}", params.id));
            McpError::invalid_params(why, None)
        })?;

        let mut idx = self.local_index.lock().await;
        idx.index_paper_mock(&paper)
            .await
            .map_err(|e| McpError::internal_error(format!("Indexing failed: {}", e), None))?;

        Ok(CallToolResult::success(vec![ContentBlock::text(format!(
            "Indexed: {} - {}",
            paper.id, paper.title
        ))]))
    }

    #[tool(description = "Search for papers and bulk-index all results into the local index")]
    async fn index_from_query(
        &self,
        Parameters(params): Parameters<IndexFromQueryParams>,
    ) -> Result<CallToolResult, McpError> {
        let max = params.max_results.unwrap_or(10).min(50);
        let source_filter = params.source.map(|s| vec![s]);

        let (papers, failures) = search::federated_search(
            &self.sources,
            &params.query,
            max,
            source_filter.as_deref(),
            &SearchOptions::default(),
        )
        .await;
        if papers.is_empty() && !failures.is_empty() {
            return Err(McpError::internal_error(failures.join("; "), None));
        }

        let mut idx = self.local_index.lock().await;
        let mut indexed = 0;
        for paper in &papers {
            if idx.index_paper_mock(paper).await.is_ok() {
                indexed += 1;
            }
        }

        let mut text = format!(
            "Indexed {} of {} papers from query: {}",
            indexed,
            papers.len(),
            params.query
        );
        if !failures.is_empty() {
            text += &format!("\nUnavailable: {}", failures.join("; "));
        }
        Ok(CallToolResult::success(vec![ContentBlock::text(text)]))
    }

    #[tool(description = "Find open-access PDF URL for a paper via Unpaywall (requires DOI)")]
    async fn get_pdf_url(
        &self,
        Parameters(params): Parameters<GetPdfUrlParams>,
    ) -> Result<CallToolResult, McpError> {
        let client = self.unpaywall.as_ref().ok_or_else(|| {
            McpError::invalid_params(
                "Unpaywall not configured. Set UNPAYWALL_EMAIL environment variable.".to_string(),
                None,
            )
        })?;

        match client.get_pdf_url(&params.doi).await {
            Ok(Some(url)) => Ok(CallToolResult::success(vec![ContentBlock::text(format!(
                "PDF URL: {}",
                url
            ))])),
            Ok(None) => Ok(CallToolResult::success(vec![ContentBlock::text(format!(
                "No open-access PDF found for DOI: {}",
                params.doi
            ))])),
            Err(e) => Err(McpError::internal_error(
                format!("Unpaywall error: {}", e),
                None,
            )),
        }
    }

    #[tool(
        description = "Create an institution-routed browser URL for a DOI or publisher URL. Authentication and MFA remain in the user's browser; this server never accepts credentials."
    )]
    async fn get_institutional_access_url(
        &self,
        Parameters(params): Parameters<GetInstitutionalAccessUrlParams>,
    ) -> Result<CallToolResult, McpError> {
        let access = self.institutional_access.as_ref().ok_or_else(|| {
            McpError::invalid_params(
                "Institutional access not configured. Set PAPER_SEARCH_LIBRARY_PROXY_URL and optionally PAPER_SEARCH_INSTITUTION_NAME.".to_string(),
                None,
            )
        })?;

        let target_url = match (params.doi, params.url) {
            (Some(doi), None) => {
                let doi = doi
                    .trim()
                    .strip_prefix("doi:")
                    .unwrap_or(doi.trim())
                    .trim_start_matches("https://doi.org/");
                if doi.is_empty() || !doi.contains('/') {
                    return Err(McpError::invalid_params(
                        "doi must be a non-empty DOI such as 10.1103/PhysRevA.1.1".to_string(),
                        None,
                    ));
                }
                format!("https://doi.org/{}", doi)
            }
            (None, Some(url)) => url,
            (Some(_), Some(_)) => {
                return Err(McpError::invalid_params(
                    "Supply either doi or url, not both".to_string(),
                    None,
                ))
            }
            (None, None) => {
                return Err(McpError::invalid_params(
                    "Supply either doi or url".to_string(),
                    None,
                ))
            }
        };

        let link = access.access_link(&target_url).map_err(|err| {
            McpError::invalid_params(
                format!("Cannot create institutional access URL: {}", err),
                None,
            )
        })?;
        let json = serde_json::to_string_pretty(&link).map_err(|err| {
            McpError::internal_error(format!("Serialization error: {}", err), None)
        })?;
        Ok(CallToolResult::success(vec![ContentBlock::text(json)]))
    }

    #[tool(
        description = "Prepare a user-mediated institutional login. Returns a browser URL and a private staging path for an out-of-band Netscape cookie export; never supply cookie values to MCP."
    )]
    async fn start_institutional_session(
        &self,
        Parameters(params): Parameters<StartInstitutionalSessionParams>,
    ) -> Result<CallToolResult, McpError> {
        let access = self.institutional_access.as_ref().ok_or_else(|| {
            McpError::invalid_params("Institutional access is not configured".to_string(), None)
        })?;
        let sessions = self.institutional_sessions.as_ref().ok_or_else(|| {
            McpError::invalid_params(
                "Institutional session storage is unavailable. PAPER_SEARCH_DATA_DIR must be outside the repository with a usable OS keyring.".to_string(),
                None,
            )
        })?;
        let target = institutional_target_url(params.doi, params.url)?;
        let link = access.access_link(&target).map_err(|error| {
            McpError::invalid_params(format!("Cannot prepare institutional URL: {error}"), None)
        })?;
        let authentication_url = reqwest::Url::parse(&link.access_url).map_err(|_| {
            McpError::internal_error("Prepared institutional URL is invalid".to_string(), None)
        })?;
        let sessions = Arc::clone(sessions);
        let start = tokio::task::spawn_blocking(move || sessions.start(&authentication_url))
            .await
            .map_err(|_| {
                McpError::internal_error(
                    "Institutional session preparation failed".to_string(),
                    None,
                )
            })?
            .map_err(|error| {
                McpError::invalid_params(
                    format!("Institutional session unavailable: {error}"),
                    None,
                )
            })?;
        json_result(&start)
    }

    #[tool(
        description = "Complete a prepared institutional session after the user has logged in through a real browser and exported scoped cookies to the prepared private file. Accepts only the non-secret request ID."
    )]
    async fn complete_institutional_session(
        &self,
        Parameters(params): Parameters<CompleteInstitutionalSessionParams>,
    ) -> Result<CallToolResult, McpError> {
        let sessions = self.institutional_sessions.as_ref().ok_or_else(|| {
            McpError::invalid_params(
                "Institutional session storage is unavailable".to_string(),
                None,
            )
        })?;
        let sessions = Arc::clone(sessions);
        let status = tokio::task::spawn_blocking(move || sessions.complete(&params.request_id))
            .await
            .map_err(|_| {
                McpError::internal_error(
                    "Institutional session completion failed".to_string(),
                    None,
                )
            })?
            .map_err(|error| {
                McpError::invalid_params(
                    format!("Institutional session not completed: {error}"),
                    None,
                )
            })?;
        json_result(&status)
    }

    #[tool(
        description = "Report institutional-session health, scope, expiry, and protection status without returning cookie names or values."
    )]
    async fn institutional_session_status(&self) -> Result<CallToolResult, McpError> {
        let Some(sessions) = self.institutional_sessions.as_ref() else {
            return json_result(self.institutional_session_fallback_status.as_ref());
        };
        let sessions = Arc::clone(sessions);
        let status = tokio::task::spawn_blocking(move || sessions.status())
            .await
            .map_err(|_| {
                McpError::internal_error("Institutional session status failed".to_string(), None)
            })?
            .map_err(|error| {
                McpError::internal_error(
                    format!("Institutional session status failed: {error}"),
                    None,
                )
            })?;
        json_result(&status)
    }

    #[tool(
        description = "Retrieve one explicitly requested, licensed PDF through a ready institutional session. Open access must be checked first. HTTPS:443 only; strict SSRF, redirect, size, PDF, path, and rate controls apply."
    )]
    async fn retrieve_institutional_pdf(
        &self,
        Parameters(params): Parameters<RetrieveInstitutionalPdfParams>,
    ) -> Result<CallToolResult, McpError> {
        if !params.confirmed_open_access_unavailable || !params.confirmed_authorized_access {
            return Err(McpError::invalid_params(
                "Both open-access-unavailable and authorized-access confirmations must be true"
                    .to_string(),
                None,
            ));
        }
        if let (Some(doi), Some(unpaywall)) = (params.doi.as_deref(), self.unpaywall.as_ref()) {
            if let Ok(Some(open_url)) = unpaywall.get_pdf_url(doi).await {
                return Ok(CallToolResult::success(vec![ContentBlock::text(format!(
                    "Open-access PDF available; institutional fallback not used. PDF URL: {}",
                    open_url
                ))]));
            }
        }
        let access = self.institutional_access.as_ref().ok_or_else(|| {
            McpError::invalid_params("Institutional access is not configured".to_string(), None)
        })?;
        let sessions = self.institutional_sessions.as_ref().ok_or_else(|| {
            McpError::invalid_params(
                "Institutional session storage is unavailable".to_string(),
                None,
            )
        })?;
        let retriever = self.institutional_retriever.as_ref().ok_or_else(|| {
            McpError::invalid_params("Institutional retrieval is unavailable".to_string(), None)
        })?;
        let source_url = reqwest::Url::parse(&params.url).map_err(|_| {
            McpError::invalid_params("url must be a valid HTTPS URL".to_string(), None)
        })?;
        let link = access.access_link(source_url.as_str()).map_err(|error| {
            McpError::invalid_params(format!("Institutional target rejected: {error}"), None)
        })?;
        let institutional_url = reqwest::Url::parse(&link.access_url).map_err(|_| {
            McpError::internal_error("Prepared institutional URL is invalid".to_string(), None)
        })?;
        let sessions = Arc::clone(sessions);
        let jar = tokio::task::spawn_blocking(move || sessions.load_jar())
            .await
            .map_err(|_| {
                McpError::internal_error("Institutional session load failed".to_string(), None)
            })?
            .map_err(|error| {
                McpError::invalid_params(
                    format!("Institutional session is not ready: {error}"),
                    None,
                )
            })?;
        let result = retriever
            .retrieve(
                &jar,
                institutional_url,
                &source_url,
                params.doi.as_deref(),
                params.filename.as_deref(),
            )
            .await
            .map_err(|error| {
                McpError::invalid_params(format!("Institutional retrieval refused: {error}"), None)
            })?;
        json_result(&result)
    }

    #[tool(
        description = "Delete the locally stored institutional session, pending plaintext exports, and its OS-keyring key. This does not revoke the institution's server-side session."
    )]
    async fn clear_institutional_session(&self) -> Result<CallToolResult, McpError> {
        let sessions = self.institutional_sessions.as_ref().ok_or_else(|| {
            McpError::invalid_params(
                "Institutional session storage is unavailable".to_string(),
                None,
            )
        })?;
        let sessions = Arc::clone(sessions);
        let status = tokio::task::spawn_blocking(move || sessions.clear())
            .await
            .map_err(|_| {
                McpError::internal_error("Institutional session deletion failed".to_string(), None)
            })?
            .map_err(|error| {
                McpError::internal_error(
                    format!("Institutional session deletion failed: {error}"),
                    None,
                )
            })?;
        json_result(&status)
    }
}

impl PaperSearchServer {
    /// Citations (when `cites` holds also_cites and query) or references from the first
    /// source that returns records, with that source's total.
    async fn query_relation(
        &self,
        p: &RelationParams,
        cites: Option<(&[String], Option<&str>)>,
    ) -> RelationOutput {
        let limit = p.limit.unwrap_or(25).clamp(1, 10_000);
        let mut out = RelationOutput::default();
        let mut queried = false;
        for src in self.sources.iter() {
            if let Some(target) = p.source.as_deref() {
                if !src.name().eq_ignore_ascii_case(target) {
                    continue;
                }
            }
            queried = true;
            let result = match cites {
                Some((also, search)) => src.get_citations(&p.id, limit, also, search).await,
                None => src.get_references(&p.id, limit).await,
            };
            match result {
                Ok(r) if !r.results.is_empty() => {
                    return RelationOutput {
                        source: Some(src.name().to_string()),
                        relations: r,
                        errors: Vec::new(),
                    }
                }
                Ok(r) if r.total.is_some() && out.source.is_none() => {
                    out.source = Some(src.name().to_string());
                    out.relations = r;
                }
                Ok(_) => {}
                Err(e) => {
                    tracing::warn!("Source {} failed: {}", src.name(), e);
                    out.errors.push(format!("{}: {}", src.name(), e));
                }
            }
        }
        if !queried {
            out.errors.push(format!(
                "source {} is not enabled",
                p.source.as_deref().unwrap_or("")
            ));
        }
        out
    }
}

#[tool_handler]
impl ServerHandler for PaperSearchServer {
    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        context: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> Result<ListToolsResult, McpError> {
        let stateless = context
            .protocol_version()
            .is_some_and(|version| version >= ProtocolVersion::V_2026_07_28);
        Ok(ListToolsResult {
            result_type: Some(ResultType::COMPLETE),
            tools: self.tool_router.list_all(),
            meta: None,
            next_cursor: None,
            ttl_ms: stateless.then_some(300_000),
            cache_scope: stateless.then_some(CacheScope::Public),
        })
    }

    fn get_info(&self) -> ServerInfo {
        ServerInfo::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::from_build_env())
            .with_instructions(
                "Search, index, and retrieve scientific papers across open journals. \
                 Supports arXiv, INSPIRE-HEP, Semantic Scholar, OpenAlex and CrossRef. \
                 Passage search supports Semantic Scholar and local OpenScholar. Paper sources also include NASA ADS, Europe PMC, DOAJ, Hexagon, DataCite (datasets, only when named in sources), and opt-in OpenAIRE, Elicit, viXra and aiXiv. The discover tool covers opt-in LKM claims, ORKG comparisons, scite citation stance and Edison synthesis. Local hybrid search with \
                 BM25 + SPECTER2 embeddings. Can create browser-mediated institutional \
                 access URLs when a library proxy is configured; credentials never pass \
                 through the MCP server.",
            )
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::from_default_env())
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .init();

    tracing::info!("Starting paper-search MCP server");

    let server = PaperSearchServer::create().await?;
    let service = server.serve(stdio()).await?;
    service.waiting().await?;

    Ok(())
}

fn source_from_prefixed_id(id: &str) -> Option<&'static str> {
    if id.starts_with("arxiv:") {
        Some("arxiv")
    } else if id.starts_with("inspire:") {
        Some("inspire")
    } else if id.starts_with("s2:") {
        Some("semantic_scholar")
    } else if id.starts_with("ads:") {
        Some("ads")
    } else if id.starts_with("doi:") {
        Some("crossref")
    } else if id.starts_with("pmid:") {
        Some("europepmc")
    } else if id.starts_with("doaj:") {
        Some("doaj")
    } else if id.starts_with("openaire:") {
        Some("openaire")
    } else if id.starts_with("elicit:") {
        Some("elicit")
    } else if id.starts_with("datacite:") {
        Some("datacite")
    } else if id.starts_with("vixra:") {
        Some("vixra")
    } else if id.starts_with("hexagon:") {
        Some("hexagon")
    } else if id.starts_with("aixiv:") {
        Some("aixiv")
    } else if id.starts_with("openalex:") {
        Some("openalex")
    } else {
        None
    }
}

fn institutional_target_url(doi: Option<String>, url: Option<String>) -> Result<String, McpError> {
    match (doi, url) {
        (Some(doi), None) => {
            let doi = doi
                .trim()
                .strip_prefix("doi:")
                .unwrap_or(doi.trim())
                .trim_start_matches("https://doi.org/");
            if doi.is_empty() || !doi.contains('/') {
                return Err(McpError::invalid_params(
                    "doi must be a non-empty DOI such as 10.1103/PhysRevA.1.1".to_string(),
                    None,
                ));
            }
            Ok(format!("https://doi.org/{doi}"))
        }
        (None, Some(url)) => Ok(url),
        (Some(_), Some(_)) => Err(McpError::invalid_params(
            "Supply either doi or url, not both".to_string(),
            None,
        )),
        (None, None) => Err(McpError::invalid_params(
            "Supply either doi or url".to_string(),
            None,
        )),
    }
}

/// Sources whose get_paper resolves a `doi:` ID and can return an abstract.
const DOI_ABSTRACT_SOURCES: [&str; 4] = ["doaj", "europepmc", "semantic_scholar", "datacite"];

/// An abstract another source holds for `doi`, labelled with that source. Only a record
/// carrying the same DOI counts.
async fn abstract_for_doi(
    sources: &[Arc<dyn PaperSource>],
    found_by: &str,
    doi: &str,
) -> Option<String> {
    let id = format!("doi:{doi}");
    for src in sources
        .iter()
        .filter(|s| s.name() != found_by && DOI_ABSTRACT_SOURCES.contains(&s.name()))
    {
        match src.get_paper(&id).await {
            Ok(Some(p))
                if p.doi
                    .as_deref()
                    .is_some_and(|d| d.eq_ignore_ascii_case(doi)) =>
            {
                if let Some(text) = p.abstract_text {
                    return Some(format!("{text}\n\n[abstract from {}]", src.name()));
                }
            }
            Ok(_) => {}
            Err(e) => tracing::warn!("Source {} failed for abstract lookup: {}", src.name(), e),
        }
    }
    None
}

fn json_result<T: serde::Serialize>(value: &T) -> Result<CallToolResult, McpError> {
    let json = serde_json::to_string_pretty(value)
        .map_err(|_| McpError::internal_error("Serialization failed".to_string(), None))?;
    Ok(CallToolResult::success(vec![ContentBlock::text(json)]))
}

fn unavailable_session_status(
    config: &Config,
    state: &str,
    operational_note: &str,
) -> serde_json::Value {
    serde_json::json!({
        "state": state,
        "institution": config.institution_name.as_deref().unwrap_or("Configured institution"),
        "protection": "not_checked",
        "expires_at": null,
        "domains": [],
        "cookie_count": 0,
        "pending_request_count": 0,
        "plaintext_export_present": false,
        "plaintext_export_oldest_age_seconds": null,
        "operational_note": operational_note,
    })
}

#[cfg(test)]
mod tests {
    use super::{abstract_for_doi, apis, source_from_prefixed_id, Arc, PaperSource};

    /// A source whose get_paper returns one fixed record.
    struct Fixed(&'static str, Option<&'static str>, Option<&'static str>);

    #[async_trait::async_trait]
    impl PaperSource for Fixed {
        fn name(&self) -> &str {
            self.0
        }
        async fn search(
            &self,
            _: &str,
            _: u32,
            _: &apis::SearchOptions,
        ) -> Result<Vec<apis::PaperResult>, apis::SourceError> {
            Ok(vec![])
        }
        async fn get_paper(&self, _: &str) -> Result<Option<apis::PaperResult>, apis::SourceError> {
            Ok(Some(apis::PaperResult {
                id: String::new(),
                title: String::new(),
                authors: vec![],
                abstract_text: self.2.map(String::from),
                year: None,
                source: self.0.to_string(),
                doi: self.1.map(String::from),
                arxiv_id: None,
                url: String::new(),
                pdf_url: None,
                citation_count: None,
                published_at: None,
                ranking_date: None,
            }))
        }
    }

    #[tokio::test]
    async fn abstract_comes_from_another_source_with_the_same_doi() {
        let doi = "10.1038/s41598-021-89753-9";
        let sources: Vec<Arc<dyn PaperSource>> = vec![
            Arc::new(Fixed("crossref", Some(doi), Some("ignored: found_by"))),
            Arc::new(Fixed("doaj", Some("10.1/other"), Some("wrong paper"))),
            Arc::new(Fixed("arxiv", Some(doi), Some("not asked: no DOI lookup"))),
            Arc::new(Fixed("openalex", Some(doi), None)),
            Arc::new(Fixed(
                "europepmc",
                Some("10.1038/S41598-021-89753-9"),
                Some("Text."),
            )),
        ];
        assert_eq!(
            abstract_for_doi(&sources, "crossref", doi).await.as_deref(),
            Some("Text.\n\n[abstract from europepmc]")
        );
        assert_eq!(abstract_for_doi(&sources[..4], "crossref", doi).await, None);
    }

    #[test]
    fn prefixed_ids_route_to_existing_sources() {
        assert_eq!(source_from_prefixed_id("arxiv:2401.00001"), Some("arxiv"));
        assert_eq!(
            source_from_prefixed_id("doi:10.1234/example"),
            Some("crossref")
        );
        assert_eq!(source_from_prefixed_id("pmid:12345"), Some("europepmc"));
        assert_eq!(source_from_prefixed_id("openaire:sample"), Some("openaire"));
        assert_eq!(source_from_prefixed_id("openalex:W123"), Some("openalex"));
        assert_eq!(
            source_from_prefixed_id("datacite:10.5281/zenodo.4382343"),
            Some("datacite")
        );
    }

    #[test]
    fn prefixed_vixra_id_still_routes_to_vixra() {
        assert_eq!(source_from_prefixed_id("vixra:2603.0090"), Some("vixra"));
        assert_eq!(
            source_from_prefixed_id("hexagon:2610.00588"),
            Some("hexagon")
        );
        assert_eq!(
            source_from_prefixed_id("aixiv:aixiv.261026.000001"),
            Some("aixiv")
        );
    }
}
