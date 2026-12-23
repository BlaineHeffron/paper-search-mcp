# Discovery sources

What each opt-in provider returns, what access it needs, and what has been tested. Interfaces were checked against first-party documentation on 2026-12-23.

Every result is a lead. Check it against the paper before using it as evidence.

## Capabilities and test status

| Provider | Returns | Kind of evidence | Access | Tested |
| --- | --- | --- | --- | --- |
| [OpenAIRE](https://graph.openaire.eu/docs/next/apis/graph-api/research-products/examples/) | Publication metadata | Retrieval | Public | Offline and live |
| [Semantic Scholar snippets](https://api.semanticscholar.org/api-docs/graph) | Text passages with corpus ID and offsets | Retrieval of source text | Public, rate limited. Key optional | Offline. The live call without a key returned 429 |
| [OpenScholar](https://github.com/AkariAsai/OpenScholar/tree/main/retriever/api) | peS2o passages with ID and score | Retrieval of source text | Your own local server | Offline only |
| [ORKG](https://docs.orkg.org/) | Comparisons and their tables | Structured data curated by contributors | Public. Content is [CC0](https://orkg.org/page/terms-of-use) | Offline and live |
| [scite](https://docs.scite.ai/) tally | Supporting, contradicting and mentioning counts | Machine classification | Public | Offline and live |
| [scite](https://docs.scite.ai/guides/smart-citations) citations | Citing DOI, stance, confidence, section | Machine classification | Key with special access, arranged through scite sales | Offline only |
| [LKM](https://github.com/dptech-corp/bohrium-skills/tree/main/en/bohrium-lkm) | Claims, reasoning chains, traces, paper graphs | Claims extracted by a model | AccessKey. 1,000 calls a month free, then CNY 0.05 each | Offline only |
| [Elicit](https://docs.elicit.com/) | Paper metadata and abstracts | Retrieval | Key, Pro plan or above | Offline only |
| [Edison](https://docs.edisonscientific.com/edison-client/tasks) | A cited answer to a question | AI synthesis | Key. Jobs use plan credits | Offline only |

"Offline only" means the request and response handling was tested against synthetic replies written from the provider's documentation. No authenticated or paid call has been made, so a real account may show differences.

## Known gaps

**LKM**
- The OpenAPI file describes `data` only as an object. Field names come from the vendor's command reference.
- A claim can lose a condition, and a graph can carry another paper's DOI. A graph can also be empty for a paper LKM knows.
- No terms covering storage or reuse of extracted claims could be read. The terms page returned no readable text to a plain request.
- PDF parsing, feedback, references, variable lookup, tags and date filters are not exposed.

**ORKG**
- The API matches words in comparison titles only. It does not search table contents.
- `offset` must be a multiple of `limit`.
- Tables are returned whole and can be large. Empty cells stay `null`.

**scite**
- The citation graph has no citation text. The Search API can return text, but it is hidden for self-service keys, and research use needs a separate licence. It is not implemented.
- `limit` and `offset` count citing papers. One paper can contribute several rows, and they can disagree.
- The terms page refused an automated request, so it has not been reviewed.

**Elicit**
- Search has no paging and no ID lookup. Use the DOI with `get_paper`.
- Records have a year but no full date. Year-only records are dated 1 January, so a `date_from` later in a year drops that year's records.
- Records without a title or any identifier are dropped.
- Reports, systematic reviews and research agents are not exposed. The terms page refused an automated request, so it has not been reviewed.

**Edison**
- [Kosmos is not available via API](https://docs.edisonscientific.com/edison-client/tasks), so it is not offered.
- Edison publishes a Python client, not an HTTP specification. The requests follow edison-client 0.19.0.
- Starting a job returns a task ID. Read it later with `edison_task`. If starting a job fails, check the Edison site before retrying, because the job may exist.
- The high-reasoning, analysis and molecules jobs, and file uploads, are not exposed.

## Behaviour shared by these providers

- A provider runs only when `PAPER_SEARCH_SOURCES` names it. Every `discover` call goes to one provider.
- Calls that may cost money are refused before anything is sent unless `confirm_charge` is true.
- `next_offset` is `null` when the provider reports no further results.
- A missing key, rejected key, exhausted quota, rate limit, timeout or unknown record is an error that names the cause. An empty list means the provider answered and found nothing.
- Keys are sent only to their provider. Redirects are not followed, provider error pages are not quoted, and a key echoed in a reply is replaced with `[redacted]`. The one exception to one host per provider is a finished Edison job, whose answer is downloaded without credentials from the storage link Edison returns.

## Repeat the checks

```sh
cargo test
```

The tests use loopback servers and synthetic replies. `tests/discovery_mcp.rs` drives the built server over stdio with a dead proxy, so it sends nothing out.

The live checks used public data without keys: `orkg_search` for "author name disambiguation", `orkg_comparison` for `R6187`, `scite_tally` for `10.1038/nature12373`, and `search_papers` for "neutron lifetime" with `sources` set to `openaire`.
