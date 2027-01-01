//! `kapi mcp [--url URL] [--token-env VAR | --token-file FILE]`:
//! view-scoped, read-only stdio JSON-RPC 2.0 MCP server.
//!
//! Security boundary:
//! - Never opens the raw vault directly; every query goes over HTTP to `kapi` using a
//!   view-scoped `read` bearer token, so the AI client sees only what that view allows.
//! - The bearer token is never accepted as a CLI argument (only environment variable or file).
//! - Non-loopback `http://` targets are refused (only local loopback `http://` or remote `https://`).
//! - Fixed, secret-free Turkish error messages; raw HTTP error bodies, URLs, and tokens never
//!   appear in MCP responses or stderr output.
mod client;
mod protocol;
mod tools;

use crate::cli_parse::McpArgs;
use crate::{CliError, Env, Outcome};
use std::io;

pub use client::{
    validate_mcp_url, ApiReply, ClientError, HttpMcpClient, McpClient, DEFAULT_TOKEN_ENV,
    DEFAULT_URL,
};
pub use protocol::serve_stdio;

/// Entry point for `kapi mcp ...`.
pub(crate) fn run(args: &McpArgs, env: &mut Env) -> Outcome {
    let raw_url = args.url.as_deref().unwrap_or(DEFAULT_URL);
    let url = validate_mcp_url(raw_url).map_err(CliError)?;
    let token = client::resolve_token(args)?;
    let client = HttpMcpClient::new(url, token).map_err(CliError)?;
    let stdin = io::stdin();
    serve_stdio(stdin.lock(), env.out.as_mut(), &client)
        .map_err(|_| CliError::new("MCP akışı okunamadı veya yazılamadı."))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::VERSION;
    use serde_json::{json, Value};
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::io::Cursor;
    use std::time::Duration;

    struct FakeClient {
        replies: RefCell<VecDeque<Result<ApiReply, ClientError>>>,
        requests: RefCell<Vec<String>>,
        sleeps: RefCell<Vec<Duration>>,
    }

    impl FakeClient {
        fn new(replies: Vec<Result<ApiReply, ClientError>>) -> Self {
            Self {
                replies: RefCell::new(replies.into()),
                requests: RefCell::new(Vec::new()),
                sleeps: RefCell::new(Vec::new()),
            }
        }
        fn requests(&self) -> Vec<String> {
            self.requests.borrow().clone()
        }
        fn sleep_count(&self) -> usize {
            self.sleeps.borrow().len()
        }
    }

    impl McpClient for FakeClient {
        fn get(&self, path_and_query: &str) -> Result<ApiReply, ClientError> {
            self.requests.borrow_mut().push(path_and_query.to_owned());
            self.replies
                .borrow_mut()
                .pop_front()
                .unwrap_or(Err(ClientError::Network))
        }
        fn sleep(&self, duration: Duration) {
            self.sleeps.borrow_mut().push(duration);
        }
    }

    fn ok_reply(value: Value) -> Result<ApiReply, ClientError> {
        Ok(ApiReply {
            status: 200,
            body: value.to_string(),
            retry_after: None,
        })
    }

    fn run_session(lines: &[&str], client: &FakeClient) -> Vec<Value> {
        let input = format!("{}\n", lines.join("\n"));
        let mut out = Vec::new();
        serve_stdio(Cursor::new(input.as_bytes()), &mut out, client).unwrap();
        String::from_utf8(out)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    #[test]
    fn url_validation_allows_https_and_loopback_http_only() {
        for good in [
            "http://127.0.0.1:8765",
            "http://localhost:8765",
            "http://[::1]:8765",
            "https://kapi.example.org",
            "https://kapi.example.org:8443/prefix",
        ] {
            assert!(validate_mcp_url(good).is_ok(), "{good}");
        }
        for bad in [
            "http://kapi.example.org",
            "http://192.168.1.50:8765",
            "http://0.0.0.0:8765",
            "https://169.254.169.254",
            "https://user:pass@kapi.example.org",
            "https://kapi.example.org?token=abc",
            "ftp://127.0.0.1:8765",
            "",
        ] {
            assert!(validate_mcp_url(bad).is_err(), "{bad}");
        }
        let err = validate_mcp_url("http://kapi.example.org").unwrap_err();
        assert!(err.contains("yerel loopback http://"), "{err}");
        assert!(err.contains("uzak https://"), "{err}");
    }

    #[test]
    fn initialize_notifications_ping_and_tools_list() {
        let client = FakeClient::new(vec![]);
        let responses = run_session(
            &[
                r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05"}}"#,
                r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
                r#"{"jsonrpc":"2.0","id":2,"method":"ping"}"#,
                r#"{"jsonrpc":"2.0","id":3,"method":"tools/list"}"#,
            ],
            &client,
        );
        assert_eq!(responses.len(), 3, "notification must produce no response");
        assert_eq!(responses[0]["id"], 1);
        assert_eq!(responses[0]["result"]["protocolVersion"], "2024-11-05");
        assert_eq!(responses[0]["result"]["capabilities"], json!({"tools": {}}));
        assert_eq!(responses[0]["result"]["serverInfo"]["name"], "kapi-mcp");
        assert_eq!(responses[0]["result"]["serverInfo"]["version"], VERSION);

        assert_eq!(responses[1]["id"], 2);
        assert_eq!(responses[1]["result"], json!({}));

        let tools = responses[2]["result"]["tools"].as_array().unwrap();
        let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert_eq!(
            names,
            vec![
                "kapi_status",
                "kapi_now",
                "kapi_timeline",
                "kapi_summary",
                "kapi_stats_top",
                "kapi_wrapped",
                "kapi_search",
                "kapi_media",
                "kapi_reviews",
            ]
        );
        for tool in tools {
            assert_eq!(tool["annotations"]["readOnlyHint"], true, "{tool}");
            assert_eq!(tool["annotations"]["destructiveHint"], false, "{tool}");
            assert_eq!(tool["inputSchema"]["additionalProperties"], false, "{tool}");
        }
    }

    #[test]
    fn every_tool_calls_its_expected_endpoint_and_polls_202_jobs() {
        let client = FakeClient::new(vec![
            ok_reply(json!({"kapi": {"locked": false}, "sources": {}})),
            ok_reply(json!({"listening": null, "watching": null, "app": null, "game": null})),
            ok_reply(json!({"items": [], "next_cursor": null})),
            Ok(ApiReply {
                status: 202,
                body: json!({"status": "pending", "job_id": "job-summary-1"}).to_string(),
                retry_after: None,
            }),
            ok_reply(json!({"year": 2026, "month": 3, "totals": {}})),
            Ok(ApiReply {
                status: 202,
                body: json!({"status": "pending", "job_id": "job-top-2"}).to_string(),
                retry_after: Some(1),
            }),
            ok_reply(json!({"kind": "artists", "items": []})),
            Ok(ApiReply {
                status: 202,
                body: json!({"status": "pending", "job_id": "job-wrap-3"}).to_string(),
                retry_after: None,
            }),
            ok_reply(json!({"year": 2025, "partial": false})),
        ]);
        let responses = run_session(
            &[
                r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"kapi_status","arguments":{}}}"#,
                r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"kapi_now"}}"#,
                r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"kapi_timeline","arguments":{"start":"2026-01-01T00:00:00Z","end":"2026-01-02T00:00:00Z","type":"listen,watch","limit":25}}}"#,
                r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"kapi_summary","arguments":{"year":2026,"month":3,"limit":5}}}"#,
                r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"kapi_stats_top","arguments":{"kind":"artists","start":"2026-01-01","end":"2026-02-01","limit":10}}}"#,
                r#"{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"kapi_wrapped","arguments":{"year":2025}}}"#,
            ],
            &client,
        );
        assert_eq!(responses.len(), 6);
        for r in &responses {
            assert_eq!(r["result"]["isError"], false, "{r}");
            let text = r["result"]["content"][0]["text"].as_str().unwrap();
            assert!(serde_json::from_str::<Value>(text).is_ok(), "{text}");
        }
        assert_eq!(client.sleep_count(), 3);
        assert_eq!(
            client.requests(),
            vec![
                "/v1/status",
                "/v1/now",
                "/v1/timeline?start=2026-01-01T00%3A00%3A00.000000Z&end=2026-01-02T00%3A00%3A00.000000Z&type=listen%2Cwatch&limit=25",
                "/v1/summary?year=2026&month=3&limit=5",
                "/v1/summary/jobs/job-summary-1",
                "/v1/stats/top?kind=artists&start=2026-01-01&end=2026-02-01&limit=10",
                "/v1/summary/jobs/job-top-2",
                "/v1/wrapped/2025",
                "/v1/summary/jobs/job-wrap-3",
            ]
        );
    }

    #[test]
    fn bad_json_unknown_methods_bad_args_and_api_errors_are_safe() {
        let secret_body = "Bearer kapi_SHOULD_NEVER_LEAK_1234567890";
        let client = FakeClient::new(vec![
            Ok(ApiReply {
                status: 401,
                body: secret_body.to_owned(),
                retry_after: None,
            }),
            Ok(ApiReply {
                status: 403,
                body: secret_body.to_owned(),
                retry_after: None,
            }),
            Ok(ApiReply {
                status: 404,
                body: secret_body.to_owned(),
                retry_after: None,
            }),
            Ok(ApiReply {
                status: 503,
                body: secret_body.to_owned(),
                retry_after: None,
            }),
        ]);
        let responses = run_session(
            &[
                "{not-json",
                r#"{"jsonrpc":"2.0","id":1,"method":"unknown/method"}"#,
                r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"kapi_delete_all","arguments":{}}}"#,
                r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"kapi_summary","arguments":{"year":1900}}}"#,
                r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"kapi_timeline","arguments":{"limit":999}}}"#,
                r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"kapi_status","arguments":{"extra":1}}}"#,
                r#"{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"kapi_status"}}"#,
                r#"{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"kapi_status"}}"#,
                r#"{"jsonrpc":"2.0","id":8,"method":"tools/call","params":{"name":"kapi_status"}}"#,
                r#"{"jsonrpc":"2.0","id":9,"method":"tools/call","params":{"name":"kapi_status"}}"#,
            ],
            &client,
        );
        assert_eq!(responses[0]["error"]["code"], -32700);
        assert_eq!(responses[1]["error"]["code"], -32601);
        assert_eq!(responses[2]["error"]["code"], -32601);
        assert_eq!(responses[3]["error"]["code"], -32602);
        assert_eq!(responses[4]["error"]["code"], -32602);
        assert_eq!(responses[5]["error"]["code"], -32602);

        for response in &responses[6..=9] {
            assert_eq!(response["result"]["isError"], true, "{response}");
            let text = response["result"]["content"][0]["text"].as_str().unwrap();
            assert!(!text.contains("kapi_SHOULD_NEVER_LEAK"), "{text}");
        }
    }

    #[test]
    fn search_media_and_reviews_endpoints_and_validation() {
        let client = FakeClient::new(vec![
            ok_reply(json!({"query": "dune", "items": [], "reviews": []})),
            ok_reply(json!({"id": "m1", "kind": "show"})),
            ok_reply(json!({"parent_id": "m1", "season": 2, "items": []})),
            ok_reply(json!({"media_item_id": "m1", "items": [], "next_cursor": null})),
            ok_reply(json!({"items": [], "next_cursor": null})),
            ok_reply(json!({"items": [], "next_cursor": null})),
            ok_reply(json!({"kind": "show", "item_key": "tmdb:123"})),
            ok_reply(json!({"kind": "show", "item_key": "a..b"})),
        ]);
        let responses = run_session(
            &[
                r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"kapi_search","arguments":{"q":"  dune  ","kind":"movie","limit":15}}}"#,
                r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"kapi_media","arguments":{"id":"item-1"}}}"#,
                r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"kapi_media","arguments":{"id":"item-1","section":"children","season":2}}}"#,
                r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"kapi_media","arguments":{"id":"item-1","section":"history","limit":10,"cursor":"abc"}}}"#,
                r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"kapi_reviews","arguments":{}}}"#,
                r#"{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"kapi_reviews","arguments":{"kind":"show","visibility":"public","min_rating":7,"sort":"rating","limit":25,"cursor":"xyz"}}}"#,
                r#"{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"kapi_reviews","arguments":{"kind":"show","item_key":"tmdb:123"}}}"#,
                r#"{"jsonrpc":"2.0","id":8,"method":"tools/call","params":{"name":"kapi_reviews","arguments":{"kind":"show","item_key":"a..b"}}}"#,
            ],
            &client,
        );
        assert_eq!(responses.len(), 8);
        for r in &responses {
            assert_eq!(r["result"]["isError"], false, "{r}");
        }
        assert_eq!(
            client.requests(),
            vec![
                "/v1/search?q=dune&kind=movie&limit=15",
                "/v1/media/item-1",
                "/v1/media/item-1/children?season=2",
                "/v1/media/item-1/history?limit=10&cursor=abc",
                "/v1/reviews",
                "/v1/reviews?kind=show&visibility=public&min_rating=7&sort=rating&limit=25&cursor=xyz",
                "/v1/reviews/show/tmdb%3A123",
                "/v1/reviews/show/a..b",
            ]
        );

        let too_long_q = format!(
            r#"{{"jsonrpc":"2.0","id":20,"method":"tools/call","params":{{"name":"kapi_search","arguments":{{"q":"{}"}}}}}}"#,
            "a".repeat(201)
        );
        let bad_cases = vec![
            r#"{"jsonrpc":"2.0","id":10,"method":"tools/call","params":{"name":"kapi_search","arguments":{"q":""}}}"#,
            r#"{"jsonrpc":"2.0","id":11,"method":"tools/call","params":{"name":"kapi_search","arguments":{"q":"   "}}}"#,
            r#"{"jsonrpc":"2.0","id":12,"method":"tools/call","params":{"name":"kapi_search","arguments":{"q":"ok\nctrl"}}}"#,
            too_long_q.as_str(),
            r#"{"jsonrpc":"2.0","id":21,"method":"tools/call","params":{"name":"kapi_search","arguments":{"q":"dune","kind":"invalid"}}}"#,
            r#"{"jsonrpc":"2.0","id":22,"method":"tools/call","params":{"name":"kapi_search","arguments":{"q":"dune","limit":51}}}"#,
            r#"{"jsonrpc":"2.0","id":30,"method":"tools/call","params":{"name":"kapi_media","arguments":{"id":"../secret"}}}"#,
            r#"{"jsonrpc":"2.0","id":31,"method":"tools/call","params":{"name":"kapi_media","arguments":{"id":"a/b"}}}"#,
            r#"{"jsonrpc":"2.0","id":32,"method":"tools/call","params":{"name":"kapi_media","arguments":{"id":"a?b=1"}}}"#,
            r#"{"jsonrpc":"2.0","id":33,"method":"tools/call","params":{"name":"kapi_media","arguments":{"id":"a#b"}}}"#,
            r#"{"jsonrpc":"2.0","id":34,"method":"tools/call","params":{"name":"kapi_media","arguments":{"id":"."}}}"#,
            r#"{"jsonrpc":"2.0","id":35,"method":"tools/call","params":{"name":"kapi_media","arguments":{"id":".."}}}"#,
            r#"{"jsonrpc":"2.0","id":64,"method":"tools/call","params":{"name":"kapi_media","arguments":{"id":"config"}}}"#,
            r#"{"jsonrpc":"2.0","id":65,"method":"tools/call","params":{"name":"kapi_media","arguments":{"id":"events","section":"children"}}}"#,
            r#"{"jsonrpc":"2.0","id":66,"method":"tools/call","params":{"name":"kapi_media","arguments":{"id":"tmdb"}}}"#,
            r#"{"jsonrpc":"2.0","id":67,"method":"tools/call","params":{"name":"kapi_media","arguments":{"id":"igdb"}}}"#,
            r#"{"jsonrpc":"2.0","id":36,"method":"tools/call","params":{"name":"kapi_media","arguments":{"id":"item-1","season":1}}}"#,
            r#"{"jsonrpc":"2.0","id":37,"method":"tools/call","params":{"name":"kapi_media","arguments":{"id":"item-1","section":"history","season":1}}}"#,
            r#"{"jsonrpc":"2.0","id":38,"method":"tools/call","params":{"name":"kapi_media","arguments":{"id":"item-1","limit":10}}}"#,
            r#"{"jsonrpc":"2.0","id":39,"method":"tools/call","params":{"name":"kapi_media","arguments":{"id":"item-1","cursor":"abc"}}}"#,
            r#"{"jsonrpc":"2.0","id":40,"method":"tools/call","params":{"name":"kapi_media","arguments":{"id":"item-1","section":"children","limit":10}}}"#,
            r#"{"jsonrpc":"2.0","id":41,"method":"tools/call","params":{"name":"kapi_media","arguments":{"id":"item-1","section":"children","cursor":"abc"}}}"#,
            r#"{"jsonrpc":"2.0","id":50,"method":"tools/call","params":{"name":"kapi_reviews","arguments":{"item_key":"tmdb:123"}}}"#,
            r#"{"jsonrpc":"2.0","id":51,"method":"tools/call","params":{"name":"kapi_reviews","arguments":{"kind":"show","item_key":"tmdb:123","sort":"rating"}}}"#,
            r#"{"jsonrpc":"2.0","id":52,"method":"tools/call","params":{"name":"kapi_reviews","arguments":{"kind":"show","item_key":"tmdb:123","limit":10}}}"#,
            r#"{"jsonrpc":"2.0","id":53,"method":"tools/call","params":{"name":"kapi_reviews","arguments":{"kind":"show","item_key":"tmdb:123","visibility":"public"}}}"#,
            r#"{"jsonrpc":"2.0","id":54,"method":"tools/call","params":{"name":"kapi_reviews","arguments":{"kind":"show","item_key":"tmdb:123","min_rating":5}}}"#,
            r#"{"jsonrpc":"2.0","id":55,"method":"tools/call","params":{"name":"kapi_reviews","arguments":{"kind":"show","item_key":"tmdb:123","cursor":"abc"}}}"#,
            r#"{"jsonrpc":"2.0","id":56,"method":"tools/call","params":{"name":"kapi_reviews","arguments":{"kind":"show","item_key":".."}}}"#,
            r#"{"jsonrpc":"2.0","id":57,"method":"tools/call","params":{"name":"kapi_reviews","arguments":{"kind":"show","item_key":"a/b"}}}"#,
            r#"{"jsonrpc":"2.0","id":58,"method":"tools/call","params":{"name":"kapi_reviews","arguments":{"sort":"oldest"}}}"#,
            r#"{"jsonrpc":"2.0","id":59,"method":"tools/call","params":{"name":"kapi_reviews","arguments":{"visibility":"friends"}}}"#,
            r#"{"jsonrpc":"2.0","id":60,"method":"tools/call","params":{"name":"kapi_reviews","arguments":{"min_rating":0}}}"#,
            r#"{"jsonrpc":"2.0","id":61,"method":"tools/call","params":{"name":"kapi_reviews","arguments":{"min_rating":11}}}"#,
            r#"{"jsonrpc":"2.0","id":62,"method":"tools/call","params":{"name":"kapi_reviews","arguments":{"kind":"album"}}}"#,
            r#"{"jsonrpc":"2.0","id":63,"method":"tools/call","params":{"name":"kapi_reviews","arguments":{"limit":201}}}"#,
        ];
        let bad_client = FakeClient::new(vec![]);
        let bad_responses = run_session(&bad_cases, &bad_client);
        assert_eq!(bad_responses.len(), bad_cases.len());
        for response in &bad_responses {
            assert_eq!(response["error"]["code"], -32602, "{response}");
        }
        assert!(bad_client.requests().is_empty());
    }
}
