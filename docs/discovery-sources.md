# Discovery and passage sources

What each provider returns, what access it needs, and what has been tested. Interfaces and links were checked on 2026-12-23.

Every result is a lead. Check it against the paper before using it as evidence.

## Capabilities and test status

| Provider | Tool | Returns | Kind of evidence | Tested |
| --- | --- | --- | --- | --- |
| OpenAIRE | `search_papers`, `get_paper` | Publication metadata | Retrieval | Offline and live |
| Elicit | `search_papers` | Paper metadata and abstracts | Retrieval | Offline only |
| Semantic Scholar snippets | `search_passages` | Text passages with corpus ID and offsets | Retrieval of source text | Offline. Live calls without a key returned 429 |
| OpenScholar | `search_passages` | peS2o passages with ID and score | Retrieval of source text | Offline only |
| ORKG | `discover` | Comparisons and their tables | Structured data curated by contributors | Offline and live |
| scite tally | `discover` | Supporting, contradicting and mentioning counts | Machine classification | Offline and live |
| scite citations | `discover` | Citing DOI, stance, confidence, section | Machine classification | Offline only |
| LKM | `discover` | Claims, reasoning chains, traces, paper graphs | Claims extracted by a model | Offline only |
| Edison | `discover` | A cited answer to a question | AI synthesis | Offline only |

"Offline only" means the request and response handling was tested against synthetic replies written from the provider's documentation. No authenticated or paid call has been made, so a real account may show differences.

## Access, contracts and terms

| Provider | How to turn it on | Cost | Contract | Terms |
| --- | --- | --- | --- | --- |
| OpenAIRE | Name it in `PAPER_SEARCH_SOURCES` | Free, 60 requests an hour without a token | [API](https://graph.openaire.eu/docs/next/apis/graph-api/research-products/examples/) | [Terms](https://graph.openaire.eu/docs/next/apis/terms/), CC BY |
| Elicit | Name it in `PAPER_SEARCH_SOURCES` and in `sources`, set `ELICIT_API_KEY` | Needs a Pro plan or above | [OpenAPI](https://docs.elicit.com/openapi.json) | [Terms](https://elicit.com/terms), not reviewed |
| Semantic Scholar | On by default. A set `PAPER_SEARCH_SOURCES` must name it. Key optional | Free, rate limited | [API](https://api.semanticscholar.org/api-docs/graph) | [License](https://www.semanticscholar.org/product/api/license), requires attribution |
| OpenScholar | Set `PAPER_SEARCH_OPENSCHOLAR_PORT`. A set `PAPER_SEARCH_SOURCES` must also name it | Your own server | [Server source](https://github.com/AkariAsai/OpenScholar/blob/main/retriever/api/serve_pes2o.py) | [Code licence](https://github.com/AkariAsai/OpenScholar/blob/main/LICENSE), Apache 2.0. Corpus terms not reviewed |
| ORKG | Name it in `PAPER_SEARCH_SOURCES` | Free | [API reference](https://docs.orkg.org/reference.html), [controller source](https://gitlab.com/TIBHannover/orkg/orkg-backend/-/blob/master/content-types/content-types-adapter-input-rest-spring-mvc/src/main/kotlin/org/orkg/contenttypes/adapter/input/rest/ComparisonController.kt) | [Terms](https://orkg.org/page/terms-of-use), CC0 |
| scite | Name it in `PAPER_SEARCH_SOURCES`. Citations also need `SCITE_API_KEY` with special access, arranged through scite sales | Tallies are free. See [plans](https://docs.scite.ai/pricing-and-plans) | [OpenAPI](https://api.scite.ai/openapi.json), [access](https://docs.scite.ai/authentication) | [Terms](https://scite.ai/terms), not reviewed |
| LKM | Name it in `PAPER_SEARCH_SOURCES`, set `BOHR_ACCESS_KEY` | 1,000 calls a month free, then CNY 0.05 each. See [pricing](https://docs.bohrium.com/en/docs/bohrctl/pricing) | [OpenAPI](https://github.com/dptech-corp/bohrium-skills/blob/9c055367e908a97e1dc7ed2286faad2fdcacf849/docs/api/openapi.json), [command reference](https://github.com/dptech-corp/bohrium-skills/blob/main/en/bohrium-lkm/references/commands.md) | No readable terms found |
| Edison | Name it in `PAPER_SEARCH_SOURCES`, set `EDISON_API_KEY` | New jobs use plan credits. Reading a job is not documented as charged | [Task guide](https://docs.edisonscientific.com/edison-client/tasks), [Python client 0.19.0](https://pypi.org/project/edison-client/0.19.0/) | [Terms](https://edisonscientific.com/terms-of-service), not reviewed in full |

## Known gaps

**LKM**
- The OpenAPI file describes `data` only as an object. Field names come from the command reference.
- A claim can lose a condition, and a graph can carry another paper's DOI. A graph can also be empty for a paper LKM knows.
- `identity_check` in traces and graphs compares the returned ID with the requested one. It reports `MISMATCH` or `UNVERIFIED` instead of failing, because the call may already have been charged. LKM does not document where a graph states its paper, so `UNVERIFIED` may be common.
- Search stops at offset 2000. `has_more` can still be true when `next_offset` is `null`.
- PDF parsing, feedback, references, variable lookup, tags and date filters are not exposed.

**ORKG**
- The API matches words in comparison titles only. It does not search table contents.
- `offset` must be a multiple of `limit`.
- Tables are returned whole and can be large. Empty cells stay `null`.

**scite**
- The citation graph has no citation text. The Search API can return text, but it is hidden for self-service keys, and research use needs a separate licence. It is not implemented.
- `limit` and `offset` count citing papers. One paper can contribute several rows, and they can disagree.
- If any row names another target DOI or has no valid source DOI, the whole page is refused.

**Elicit**
- Search has no paging and no ID lookup. Use the DOI with `get_paper`.
- Records have a year but no full date. Year-only records are dated 1 January, so a `date_from` later in a year drops that year's records.
- Records without a title or any identifier are dropped, with a count on stderr only. If that leaves none, the call is an error.
- Elicit is asked for at most `max_results` records, so dropped or duplicate records can leave fewer.
- Reports, systematic reviews and research agents are not exposed.

**Edison**
- [Kosmos is not available via API](https://docs.edisonscientific.com/edison-client/tasks), so it is not offered.
- Edison publishes a Python client, not an HTTP specification. The requests follow that client.
- Answers are read from the v0.1 endpoint, which the client marks as deprecated. The v0.2 endpoint returns a link to a storage host that Edison does not name, so it is not used. If v0.1 is removed, `edison_task` will fail with an error.
- Starting a job returns a task ID. Read it later with `edison_task`. If starting a job fails, check the Edison site before retrying, because the job may exist.
- The high-reasoning, analysis and molecules jobs, and file uploads, are not exposed.

**OpenAIRE**
- Tokens are not supported, so the 60 requests an hour limit applies.
- Search drops malformed records, noted on stderr only. If that leaves none, or an ID lookup returns a malformed record, the call is an error.

## Shared behaviour

- Each `discover` and `search_passages` call goes to one provider, with no fallback.
- All LKM calls and new Edison jobs are refused before anything is sent unless `confirm_charge` is true. Other calls have no such check, including Elicit searches, which use your plan.
- `next_offset` is `null` when there is nothing more to request. Operations without pages refuse an `offset`.
- In `discover` and `search_passages`, a missing or rejected key, exhausted quota, rate limit, timeout or unknown record is an error. Causes are named where the provider signals them by HTTP status.
- LKM reports errors inside a successful reply, so its code and message are passed on.
- In `search_papers`, OpenAIRE and Elicit failures are returned as described in the README. Other sources log failures only.
- DOIs with a `.` or `..` path segment are refused, because URL handling would turn them into another DOI.
- Redirects are not followed and replies over 32 MiB are refused. HTTP error pages are not quoted.
- Keys are sent only to their provider. A key repeated in a reply is replaced with `[redacted]`.

## Repeat the checks

```sh
cargo test
```

The tests use loopback servers and synthetic replies. `tests/discovery_mcp.rs` drives the built server over stdio with a dead proxy, so it sends nothing out.

The live checks used public data without keys: `orkg_search` for "author name disambiguation", `orkg_comparison` for `R6187`, `scite_tally` for `10.1038/nature12373`, and `search_papers` for "neutron lifetime" with `sources` set to `openaire`.
