use super::{
    normalize_date_string, PaperResult, PaperSource, SearchOptions, SearchSort, SourceError,
};
use async_trait::async_trait;
use chrono::Datelike;
use serde::Deserialize;

const BASE_URL: &str = "https://api.datacite.org/dois";

pub struct DataCiteClient {
    client: reqwest::Client,
}

impl DataCiteClient {
    pub fn new() -> Self {
        Self {
            client: reqwest::Client::builder()
                .user_agent("paper-search-mcp/0.1")
                .build()
                .unwrap(),
        }
    }
}

#[derive(Deserialize)]
struct Response<T> {
    data: T,
}
#[derive(Deserialize)]
struct Record {
    attributes: Attributes,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Attributes {
    doi: String,
    #[serde(default)]
    titles: Vec<Title>,
    #[serde(default)]
    creators: Vec<Creator>,
    #[serde(default)]
    descriptions: Vec<Description>,
    #[serde(default)]
    dates: Vec<Date>,
    publisher: Option<String>,
    publication_year: Option<u32>,
    url: Option<String>,
}
#[derive(Deserialize)]
struct Title {
    title: Option<String>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Creator {
    name: Option<String>,
    given_name: Option<String>,
    family_name: Option<String>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Description {
    description: Option<String>,
    description_type: Option<String>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Date {
    date: Option<String>,
    date_type: Option<String>,
}

fn record_to_paper(record: Record) -> PaperResult {
    let a = record.attributes;
    let description = a
        .descriptions
        .iter()
        .find(|d| d.description_type.as_deref() == Some("Abstract"))
        .or(a.descriptions.first())
        .and_then(|d| d.description.clone());
    let note = a.publisher.map(|p| format!("[DataCite publisher: {p}]"));
    let abstract_text = [description, note]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join("\n\n");
    let published_at = a
        .dates
        .iter()
        .find(|d| d.date_type.as_deref() == Some("Issued"))
        .and_then(|d| normalize_date_string(d.date.as_deref()?))
        .or_else(|| normalize_date_string(&a.publication_year?.to_string()));

    PaperResult {
        id: format!("datacite:{}", a.doi),
        title: a
            .titles
            .into_iter()
            .find_map(|t| t.title)
            .unwrap_or_default(),
        authors: a
            .creators
            .into_iter()
            .filter_map(|c| match (c.given_name, c.family_name) {
                (Some(given), Some(family)) => Some(format!("{given} {family}")),
                _ => c.name,
            })
            .collect(),
        abstract_text: Some(abstract_text).filter(|t| !t.is_empty()),
        year: a.publication_year,
        source: "datacite".to_string(),
        url: a
            .url
            .unwrap_or_else(|| format!("https://doi.org/{}", a.doi)),
        doi: Some(a.doi),
        arxiv_id: None,
        pdf_url: None,
        citation_count: None,
        published_at: published_at.clone(),
        ranking_date: published_at,
    }
}

fn search_params(
    query: &str,
    max_results: u32,
    options: &SearchOptions,
) -> Vec<(&'static str, String)> {
    let mut params = vec![
        // Lucene operators in free text turn into field lookups or HTTP 400s.
        (
            "query",
            query.replace(|c| "()[]{}:/^~!?\\".contains(c), " "),
        ),
        ("resource-type-id", "dataset".to_string()),
        ("page[size]", max_results.min(100).to_string()),
        (
            "sort",
            // The API's `published` sort is a no-op; DOI creation date is the closest it has.
            match options.sort {
                SearchSort::DateDesc => "-created",
                SearchSort::DateAsc => "created",
                SearchSort::Relevance | SearchSort::Hybrid => "relevance",
            }
            .to_string(),
        ),
    ];
    if options.date_from.is_some() || options.date_to.is_some() {
        // Year granularity; federated_search applies the exact bounds.
        let from = options.date_from.map_or(1000, |d| d.year());
        let to = options.date_to.map_or(9999, |d| d.year());
        params.push(("published", format!("{from},{to}")));
    }
    params
}

#[async_trait]
impl PaperSource for DataCiteClient {
    fn name(&self) -> &str {
        "datacite"
    }

    async fn search(
        &self,
        query: &str,
        max_results: u32,
        options: &SearchOptions,
    ) -> Result<Vec<PaperResult>, SourceError> {
        let resp: Response<Vec<Record>> = self
            .client
            .get(BASE_URL)
            .query(&search_params(query, max_results, options))
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        Ok(resp.data.into_iter().map(record_to_paper).collect())
    }

    async fn get_paper(&self, id: &str) -> Result<Option<PaperResult>, SourceError> {
        let doi = id.strip_prefix("datacite:").unwrap_or(id);
        let doi = doi.strip_prefix("doi:").unwrap_or(doi);
        if !doi.starts_with("10.") {
            return Ok(None);
        }
        let mut url = reqwest::Url::parse(BASE_URL).unwrap();
        url.path_segments_mut().unwrap().push(doi);
        let resp = self.client.get(url).send().await?;
        if resp.status() == 404 {
            return Ok(None);
        }
        let resp: Response<Record> = resp.error_for_status()?.json().await?;
        Ok(Some(record_to_paper(resp.data)))
    }

    async fn get_citations(&self, _id: &str) -> Result<Vec<PaperResult>, SourceError> {
        Ok(vec![])
    }
    async fn get_references(&self, _id: &str) -> Result<Vec<PaperResult>, SourceError> {
        Ok(vec![])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;

    // Recorded from api.datacite.org: two hits for "biological autoluminescence", plus
    // 10.5281/zenodo.13858397, which has no description. Unused attributes dropped.
    const SAMPLE: &str = r#"{"data":[{"id":"10.5281/zenodo.4382343","type":"dois","attributes":{"doi":"10.5281/zenodo.4382343","creators":[{"nameType":"Personal","affiliation":["Institute of Photonics and Electronics of the Czech Academy of Sciences"],"givenName":"Michal","familyName":"Cifra","name":"Cifra, Michal","nameIdentifiers":[{"nameIdentifierScheme":"ORCID","schemeUri":"https://orcid.org","nameIdentifier":"https://orcid.org/0000-0002-8853-9523"}]},{"nameType":"Personal","affiliation":["Institute of Photonics and Electronics of the Czech Academy of Sciences"],"givenName":"Petra","familyName":"Vahalová","name":"Vahalová, Petra","nameIdentifiers":[]},{"affiliation":["Institute of Photonics and Electronics of the Czech Academy of Sciences"],"name":"Kateřina Červinková","nameIdentifiers":[]}],"titles":[{"title":"Raw data for the paper on biological autoluminescence from yeast cells culture"}],"publisher":"Zenodo","publicationYear":2020,"dates":[{"date":"2020-12-21","dateType":"Issued"}],"descriptions":[{"descriptionType":"Abstract","description":"raw data of the paper on biological autoluminescence from yeast cells culture"}],"url":"https://zenodo.org/record/4382343"}},{"id":"10.25824/redu/d31ynl","type":"dois","attributes":{"doi":"10.25824/redu/d31ynl","creators":[{"nameType":"Personal","affiliation":["(Universidade Estadual de Campinas. Faculdade de Tecnologia)"],"givenName":"Cristiano De Mello","familyName":"Gallep","name":"Gallep, Cristiano De Mello","nameIdentifiers":[{"nameIdentifierScheme":"ORCID","schemeUri":"https://orcid.org","nameIdentifier":"https://orcid.org/0000-0003-2261-9560"}]}],"titles":[{"title":"todas Naturws_2012.pdf"}],"publisher":"Repositório de Dados de Pesquisa da Unicamp","publicationYear":2024,"dates":[{"date":"2024","dateType":"Issued"}],"descriptions":[{"descriptionType":"Abstract","description":"Biological autoluminescence of seedlings and local gravimetric tide data, 2007-2009"}],"url":"https://redu.unicamp.br/file.xhtml?persistentId=doi:10.25824/redu/D31YNL"}},{"id":"10.5281/zenodo.13858397","type":"dois","attributes":{"doi":"10.5281/zenodo.13858397","creators":[{"name":"Hector, Torres","nameType":"Personal","givenName":"Torres","familyName":"Hector","nameIdentifiers":[],"affiliation":[]}],"titles":[{"title":"Ocean surface temperature"}],"publisher":"Zenodo","publicationYear":2024,"dates":[{"date":"2024-09-30","dateType":"Issued"},{"date":"2024-09-29","dateType":"Available"}],"descriptions":[],"url":"https://zenodo.org/doi/10.5281/zenodo.13858397"}}]}"#;

    #[test]
    fn parses_recorded_response() {
        let resp: Response<Vec<Record>> = serde_json::from_str(SAMPLE).unwrap();
        let papers: Vec<_> = resp.data.into_iter().map(record_to_paper).collect();
        let p = &papers[0];
        assert_eq!(p.id, "datacite:10.5281/zenodo.4382343");
        assert_eq!(p.doi.as_deref(), Some("10.5281/zenodo.4382343"));
        assert!(p.title.starts_with("Raw data for the paper"));
        assert_eq!(
            p.authors,
            vec!["Michal Cifra", "Petra Vahalová", "Kateřina Červinková"]
        );
        assert_eq!(p.year, Some(2020));
        assert_eq!(p.published_at.as_deref(), Some("2020-12-21"));
        assert_eq!(p.url, "https://zenodo.org/record/4382343");
        assert_eq!(
            p.abstract_text.as_deref(),
            Some("raw data of the paper on biological autoluminescence from yeast cells culture\n\n[DataCite publisher: Zenodo]")
        );
        assert_eq!(papers[1].published_at.as_deref(), Some("2024-01-01"));
        assert_eq!(
            papers[1].abstract_text.as_deref(),
            Some("Biological autoluminescence of seedlings and local gravimetric tide data, 2007-2009\n\n[DataCite publisher: Repositório de Dados de Pesquisa da Unicamp]")
        );
        assert_eq!(papers[1].authors, vec!["Cristiano De Mello Gallep"]);
        assert_eq!(
            papers[2].abstract_text.as_deref(),
            Some("[DataCite publisher: Zenodo]")
        );
    }

    #[test]
    fn search_params_map_options() {
        let options = SearchOptions {
            sort: SearchSort::DateDesc,
            date_from: NaiveDate::from_ymd_opt(2018, 3, 1),
            date_to: None,
        };
        let params = search_params("E. coli: growth", 500, &options);
        for expected in [
            ("query", "E. coli  growth"),
            ("resource-type-id", "dataset"),
            ("page[size]", "100"),
            ("sort", "-created"),
            ("published", "2018,9999"),
        ] {
            assert!(params.contains(&(expected.0, expected.1.to_string())));
        }
        let params = search_params("x", 5, &SearchOptions::default());
        assert!(params.contains(&("sort", "relevance".to_string())));
        assert!(!params.iter().any(|(name, _)| *name == "published"));
    }
}
