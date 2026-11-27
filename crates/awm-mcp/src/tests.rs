//! The MCP server over an in-memory transport, against a scripted job API.
//!
//! The client side speaks JSON-RPC directly, as protocol version 2026-07-28
//! does: every request carries the protocol version and the client
//! capabilities in `_meta`. Waits use short intervals.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::api::{ApiResult, JobApi};
use crate::wait::Timing;
use crate::{AwmMcp, tools};
use awm_core::report::{
    BinocularsSignal, BinocularsThresholds, DetectorSignal, MarkerSignal, SentenceStats, Severity,
    SlopSignals, Span, SteIssue, TokenScore,
};
use awm_core::{
    Answer, ContextPlan, ErrorCode, Job, JobError, JobId, JobKind, JobResult, JobSpec, JobState,
    ListJobsQuery, Principal, Progress, ReviewSpec, SlopReport, SteReport, WritingType,
};
use futures::future::BoxFuture;
use rmcp::ServiceExt;
use serde_json::{Value, json};
use tokio::io::{
    AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, Lines, ReadHalf, WriteHalf,
};

const REPORT_INTERVAL: Duration = Duration::from_millis(100);

/// How a scripted job behaves when polled.
#[derive(Clone)]
struct Script {
    job: Job,
    /// Polls that still see the job running; each waits the whole poll.
    polls_left: Option<u32>,
    result: Option<JobResult>,
}

#[derive(Default)]
struct MockApi {
    jobs: Mutex<HashMap<JobId, Script>>,
    cancelled: Mutex<Vec<JobId>>,
}

fn job(kind: JobKind, state: JobState) -> Job {
    let now = jiff::Timestamp::now();
    Job {
        id: JobId::new(),
        kind,
        owner: Principal::new("alice", "host"),
        created_at: now,
        updated_at: now,
        state,
        result: None,
    }
}

fn span() -> Span {
    Span {
        start_byte: 0,
        end_byte: 5,
        line: 1,
        col: 1,
    }
}

fn ste_report(issues: usize) -> SteReport {
    SteReport {
        writing: WritingType::Procedural,
        issues: (0..issues)
            .map(|i| SteIssue {
                rule: "1.1".into(),
                severity: if i == issues - 1 {
                    Severity::Error
                } else {
                    Severity::Info
                },
                span: span(),
                message: format!("issue number {i} with a message long enough to add up"),
                alternatives: vec!["close".into()],
                meaning: None,
            })
            .collect(),
        rule_counts: vec![],
        sentences: SentenceStats::default(),
        compliant_share: 0.5,
    }
}

fn slop_report(tokens: usize) -> SlopReport {
    SlopReport {
        signals: SlopSignals {
            binoculars: BinocularsSignal {
                score: 0.8,
                thresholds: BinocularsThresholds {
                    low_fpr: 0.8536,
                    best_accuracy: 0.9015,
                    calibrated: false,
                },
            },
            detector: DetectorSignal {
                probability: 0.9,
                threshold: 0.5,
            },
            markers: MarkerSignal {
                count: 0,
                per_thousand_words: 0.0,
            },
        },
        sentences: vec![],
        top_spans: vec![],
        tokens: Some(vec![
            TokenScore {
                start_byte: 0,
                end_byte: 1,
                nll: 1.0,
                xent: 1.0,
                heat: 0.0,
            };
            tokens
        ]),
    }
}

impl MockApi {
    fn insert(&self, script: Script) -> JobId {
        let id = script.job.id;
        self.jobs.lock().unwrap().insert(id, script);
        id
    }

    fn not_found(id: JobId) -> JobError {
        JobError::new(ErrorCode::NotFound, format!("no job {id}"))
    }
}

impl JobApi for MockApi {
    fn submit(&self, spec: JobSpec, _revision_of: Option<JobId>) -> BoxFuture<'_, ApiResult<Job>> {
        let queued = job(spec.kind(), JobState::Queued);
        // Text "big" asks for a large result; reviews never finish.
        let (polls_left, result) = match &spec {
            JobSpec::Ste(spec) if spec.text == "big" => (Some(0), JobResult::Ste(ste_report(2000))),
            JobSpec::Ste(_) => (Some(2), JobResult::Ste(ste_report(3))),
            JobSpec::Slop(_) => (Some(1), JobResult::Slop(slop_report(1200))),
            JobSpec::Review(_) => (None, JobResult::Ste(ste_report(0))),
        };
        self.insert(Script {
            job: queued.clone(),
            polls_left,
            result: Some(result),
        });
        Box::pin(std::future::ready(Ok(queued)))
    }

    fn get_job(&self, id: JobId, wait: Duration) -> BoxFuture<'_, ApiResult<Job>> {
        Box::pin(async move {
            let (job, done) = {
                let mut jobs = self.jobs.lock().unwrap();
                let script = jobs.get_mut(&id).ok_or_else(|| Self::not_found(id))?;
                match &mut script.polls_left {
                    _ if script.job.state.is_terminal() => (script.job.clone(), true),
                    Some(0) => {
                        script.job.state = JobState::Completed { cached: false };
                        script.job.result = script.result.take();
                        (script.job.clone(), true)
                    }
                    Some(left) => {
                        *left -= 1;
                        (script.job.clone(), false)
                    }
                    None => (script.job.clone(), false),
                }
            };
            if done {
                return Ok(job);
            }
            tokio::time::sleep(wait).await;
            Ok(Job {
                state: JobState::Running {
                    node: "gpu1".into(),
                    progress: Progress::new("scoring", 3, 10),
                },
                ..job
            })
        })
    }

    fn cancel_job(&self, id: JobId) -> BoxFuture<'_, ApiResult<Job>> {
        let outcome = {
            let mut jobs = self.jobs.lock().unwrap();
            jobs.get_mut(&id)
                .map(|script| {
                    script.job.state = JobState::Cancelled;
                    script.job.clone()
                })
                .ok_or_else(|| Self::not_found(id))
        };
        self.cancelled.lock().unwrap().push(id);
        Box::pin(std::future::ready(outcome))
    }

    fn list_jobs(&self, _query: ListJobsQuery) -> BoxFuture<'_, ApiResult<Vec<Job>>> {
        let jobs = self.jobs.lock().unwrap();
        let jobs = jobs.values().map(|script| script.job.clone()).collect();
        Box::pin(std::future::ready(Ok(jobs)))
    }

    fn plan_review_context(&self, _spec: ReviewSpec) -> BoxFuture<'_, ApiResult<ContextPlan>> {
        let plan = ContextPlan {
            sections: vec![],
            budget: 1000,
            total: 1200,
            overflow: 200,
            suggested_cuts: vec!["s3".into()],
        };
        Box::pin(std::future::ready(Ok(plan)))
    }

    fn answer_questions(&self, id: JobId, _answers: Vec<Answer>) -> BoxFuture<'_, ApiResult<Job>> {
        Box::pin(std::future::ready(Err(Self::not_found(id))))
    }
}

/// A JSON-RPC client of the server under test.
struct TestClient {
    writer: WriteHalf<DuplexStream>,
    lines: Lines<BufReader<ReadHalf<DuplexStream>>>,
    next_id: u64,
    tasks: bool,
    notifications: Vec<Value>,
}

impl TestClient {
    fn start(api: Arc<MockApi>, tasks: bool) -> Self {
        let (client, server) = tokio::io::duplex(1 << 20);
        tokio::spawn(async move {
            let timing = Timing {
                report_interval: REPORT_INTERVAL,
                min_poll_interval: Duration::from_millis(10),
                retry_delay: Duration::from_millis(50),
            };
            let server = AwmMcp::new(api).with_timing(timing).serve(server);
            let running = server.await.unwrap();
            let _ = running.waiting().await;
        });
        let (reader, writer) = tokio::io::split(client);
        Self {
            writer,
            lines: BufReader::new(reader).lines(),
            next_id: 1,
            tasks,
            notifications: vec![],
        }
    }

    /// Sends a request and returns its result, keeping notifications.
    async fn request(&mut self, method: &str, mut params: Value) -> Result<Value, Value> {
        let capabilities = if self.tasks {
            json!({"extensions": {"io.modelcontextprotocol/tasks": {}}})
        } else {
            json!({})
        };
        params["_meta"]["io.modelcontextprotocol/protocolVersion"] = json!("2026-07-28");
        params["_meta"]["io.modelcontextprotocol/clientInfo"] =
            json!({"name": "test", "version": "0"});
        params["_meta"]["io.modelcontextprotocol/clientCapabilities"] = capabilities;
        let id = self.next_id;
        self.next_id += 1;
        let mut line = serde_json::to_vec(
            &json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}),
        )
        .unwrap();
        line.push(b'\n');
        self.writer.write_all(&line).await.unwrap();

        loop {
            let line = self
                .lines
                .next_line()
                .await
                .unwrap()
                .expect("server closed");
            let message: Value = serde_json::from_str(&line).unwrap();
            if message.get("id") == Some(&json!(id)) {
                return match message.get("result") {
                    Some(result) => Ok(result.clone()),
                    None => Err(message["error"].clone()),
                };
            }
            self.notifications.push(message);
        }
    }

    async fn call(&mut self, tool: &str, arguments: Value) -> Value {
        self.request("tools/call", json!({"name": tool, "arguments": arguments}))
            .await
            .unwrap()
    }
}

fn assert_reminders_first(result: &Value) {
    assert_eq!(
        result["content"][0]["text"].as_str(),
        Some(awm_core::reminder_block().as_str()),
        "{result}"
    );
}

fn text(result: &Value) -> &str {
    result["content"][1]["text"].as_str().unwrap()
}

#[tokio::test]
async fn lists_the_tools() {
    let mut client = TestClient::start(Arc::default(), false);
    let listed = client.request("tools/list", json!({})).await.unwrap();
    let tools = listed["tools"].as_array().unwrap();
    let names: Vec<_> = tools
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, tools::TOOLS);
    let review = &tools[2]["inputSchema"]["properties"];
    assert!(review["paper"].is_object() && review["revision_of"].is_object());
    let get_job = &tools[5];
    assert_eq!(get_job["_meta"][tools::MAX_RESULT_SIZE_META], 500_000);
    let output = &get_job["outputSchema"]["properties"];
    assert!(output["reminders"].is_object() && output["result"].is_object());
    assert!(
        !serde_json::to_string(&tools)
            .unwrap()
            .contains("\"format\":\"uint")
    );
    assert_eq!(
        get_job["inputSchema"]["properties"]["wait_seconds"]["maximum"],
        tools::MAX_WAIT_SECONDS
    );
}

#[tokio::test]
async fn plain_submit_then_wait_with_progress() {
    let api = Arc::new(MockApi::default());
    let mut client = TestClient::start(api, false);

    let submitted = client
        .call(tools::CHECK_STE, json!({"text": "Close the valve."}))
        .await;
    assert_reminders_first(&submitted);
    assert_eq!(
        submitted["structuredContent"]["result"]["job"]["state"]["status"],
        "queued"
    );
    let id = submitted["structuredContent"]["result"]["job"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(text(&submitted).contains("get_job"));

    let done = client
        .request(
            "tools/call",
            json!({
                "name": tools::GET_JOB,
                "arguments": {"job_id": id, "wait_seconds": 600},
                "_meta": {"progressToken": "p1"},
            }),
        )
        .await
        .unwrap();
    assert_reminders_first(&done);
    assert_eq!(
        done["structuredContent"]["result"]["job"]["state"]["status"],
        "completed"
    );
    assert!(text(&done).contains("ASD-STE100 check: 3 issues"));
    // The error-severity issue is listed first.
    assert!(text(&done).contains("1:1 [1.1 error] issue number 2"));

    let progress: Vec<_> = client
        .notifications
        .iter()
        .filter(|message| message["method"] == "notifications/progress")
        .collect();
    assert_eq!(progress.len(), 2, "{:?}", client.notifications);
    assert_eq!(progress[0]["params"]["progressToken"], "p1");
    assert!(
        progress[1]["params"]["progress"].as_f64() > progress[0]["params"]["progress"].as_f64()
    );
    assert!(
        progress[0]["params"]["message"]
            .as_str()
            .unwrap()
            .contains("running on gpu1, scoring 3/10")
    );
}

#[tokio::test]
async fn get_job_returns_after_the_wait() {
    let api = Arc::new(MockApi::default());
    let mut client = TestClient::start(api, false);
    let submitted = client
        .call(tools::REVIEW_PAPER, json!({"paper": "# A"}))
        .await;
    let id = submitted["structuredContent"]["result"]["job"]["id"].clone();

    let started = tokio::time::Instant::now();
    let waited = client
        .call(tools::GET_JOB, json!({"job_id": id, "wait_seconds": 1}))
        .await;
    let elapsed = started.elapsed();
    assert!(elapsed >= Duration::from_secs(1) && elapsed < Duration::from_secs(2));
    assert_eq!(
        waited["structuredContent"]["result"]["job"]["state"]["status"],
        "running"
    );
}

#[tokio::test]
async fn large_results_raise_the_size_limit_and_tokens_are_paged() {
    let api = Arc::new(MockApi::default());
    let mut client = TestClient::start(api, false);

    let big = client.call(tools::CHECK_STE, json!({"text": "big"})).await;
    let id = big["structuredContent"]["result"]["job"]["id"].clone();
    let done = client
        .call(tools::GET_JOB, json!({"job_id": id, "wait_seconds": 1}))
        .await;
    assert!(done["_meta"][tools::MAX_RESULT_SIZE_META].as_u64().unwrap() > 50_000);
    assert!(text(&done).contains("1975 more issues"));

    let slop = client.call(tools::SCORE_SLOP, json!({"text": "x"})).await;
    let id = slop["structuredContent"]["result"]["job"]["id"].clone();
    let page = client
        .call(
            tools::GET_JOB,
            json!({"job_id": id, "wait_seconds": 100, "token_offset": 1000}),
        )
        .await;
    let structured = &page["structuredContent"]["result"];
    assert!(structured["job"]["result"]["tokens"].is_null());
    assert_eq!(structured["tokens"]["offset"], 1000);
    assert_eq!(structured["tokens"]["total"], 1200);
    assert_eq!(
        structured["tokens"]["tokens"].as_array().unwrap().len(),
        200
    );
}

#[tokio::test]
async fn failures_are_readable_results() {
    let mut client = TestClient::start(Arc::default(), false);
    let missing = client
        .call(tools::GET_JOB, json!({"job_id": JobId::new()}))
        .await;
    assert_eq!(missing["isError"], true);
    assert_reminders_first(&missing);
    assert!(text(&missing).starts_with("Failed (not_found)"));

    let invalid = client.call(tools::CHECK_STE, json!({"txt": "x"})).await;
    assert_eq!(invalid["isError"], true);
    assert!(text(&invalid).contains("invalid arguments"));
}

#[tokio::test]
async fn submit_tools_run_as_tasks() {
    let api = Arc::new(MockApi::default());
    let mut client = TestClient::start(api, true);

    let created = client.call(tools::SCORE_SLOP, json!({"text": "x"})).await;
    assert_eq!(created["resultType"], "task", "{created}");
    let task_id = created["taskId"].as_str().unwrap().to_owned();
    assert!(
        created["statusMessage"]
            .as_str()
            .unwrap()
            .contains("queued")
    );

    let finished = loop {
        let task = client
            .request("tasks/get", json!({"taskId": task_id}))
            .await
            .unwrap();
        if task["status"] != "working" {
            break task;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert_eq!(finished["status"], "completed", "{finished}");
    let result = &finished["result"];
    assert_reminders_first(result);
    assert_eq!(
        result["structuredContent"]["result"]["job"]["state"]["status"],
        "completed"
    );
    assert!(text(result).contains("Binoculars 0.8000"));
}

#[tokio::test]
async fn cancelling_a_task_cancels_its_job() {
    let api = Arc::new(MockApi::default());
    let mut client = TestClient::start(api.clone(), true);

    let created = client
        .call(tools::REVIEW_PAPER, json!({"paper": "# A"}))
        .await;
    let task_id = created["taskId"].as_str().unwrap().to_owned();
    tokio::time::sleep(3 * REPORT_INTERVAL).await;
    client
        .request("tasks/cancel", json!({"taskId": task_id}))
        .await
        .unwrap();

    let status = loop {
        let task = client
            .request("tasks/get", json!({"taskId": task_id}))
            .await
            .unwrap();
        if task["status"] != "working" {
            break task["status"].clone();
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert_eq!(status, "cancelled");
    assert_eq!(api.cancelled.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn plan_review_context_is_synchronous() {
    let mut client = TestClient::start(Arc::default(), true);
    let plan = client
        .call(tools::PLAN_REVIEW_CONTEXT, json!({"paper": "# A"}))
        .await;
    assert_reminders_first(&plan);
    assert_eq!(plan["structuredContent"]["result"]["overflow"], 200);
    assert!(text(&plan).contains("It is 200 tokens over."));
}
