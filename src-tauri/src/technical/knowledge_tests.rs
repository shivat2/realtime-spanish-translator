use super::*;
use crate::knowledge::tests::{
    delete_regression_document, import_regression_file, save_regression_selection,
    set_regression_context_limits, set_regression_top_k,
};
use serde_json::Value;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    sync::oneshot,
};

pub(super) struct RetrievalPause {
    pub(super) reached: oneshot::Sender<()>,
    pub(super) release: oneshot::Receiver<()>,
}

const MERIDIAN: &str = "\
# Overview
A fictional distributed task scheduler written in Go and Rust.
# Coordination
Raft leader election picks the coordinator. Rendezvous hashing assigns tasks to workers.
# Throughput
The benchmark measured 18,420 tasks per second across eight workers.
# Scheduling latency
The benchmark measured 7.3 ms p95 scheduling latency.
# Roadmap
Dynamic worker rebalancing is planned and has yet to be implemented.
";

async fn receive<T>(receiver: &mut mpsc::UnboundedReceiver<T>) -> T {
    tokio::time::timeout(Duration::from_secs(10), receiver.recv())
        .await
        .expect("integration event timed out")
        .expect("integration sender closed")
}

struct Harness {
    worker: tokio::task::JoinHandle<()>,
    server: tokio::task::JoinHandle<()>,
    knowledge: Knowledge,
    services: AnswerServices,
    audio: watch::Sender<Option<Capture>>,
    generation: watch::Sender<u64>,
    turns: mpsc::Sender<CompletedUtterance>,
    actions: mpsc::Sender<Control>,
    requests: mpsc::UnboundedReceiver<Value>,
    events: mpsc::UnboundedReceiver<Value>,
}

impl Drop for Harness {
    fn drop(&mut self) {
        self.worker.abort();
        self.server.abort();
    }
}

impl Harness {
    async fn start(knowledge: Knowledge, capture: Capture) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/v1/responses", listener.local_addr().unwrap())
            .parse()
            .unwrap();
        let (requests_tx, requests) = mpsc::unbounded_channel();
        let server = tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let mut bytes = Vec::new();
                let head = loop {
                    if let Some(head) = bytes.windows(4).position(|chunk| chunk == b"\r\n\r\n") {
                        break head + 4;
                    }
                    assert!(socket.read_buf(&mut bytes).await.unwrap() > 0);
                };
                let headers = std::str::from_utf8(&bytes[..head]).unwrap();
                assert!(headers.starts_with("POST /v1/responses "));
                let length: usize = headers
                    .lines()
                    .filter_map(|line| line.split_once(':'))
                    .find(|(key, _)| key.eq_ignore_ascii_case("Content-Length"))
                    .unwrap()
                    .1
                    .trim()
                    .parse()
                    .unwrap();
                while bytes.len() < head + length {
                    assert!(socket.read_buf(&mut bytes).await.unwrap() > 0);
                }
                requests_tx
                    .send(serde_json::from_slice(&bytes[head..head + length]).unwrap())
                    .unwrap();
                let reply = concat!(
                    "data: {\"type\":\"response.output_text.delta\",\"delta\":\"Fixture answer.\"}\n\n",
                    "data: {\"type\":\"response.completed\"}\n\n"
                );
                let response = format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}", reply.len());
                socket.write_all(response.as_bytes()).await.unwrap();
            }
        });
        let (events_tx, events) = mpsc::unbounded_channel();
        let services = AnswerServices {
            knowledge: knowledge.clone(),
            transport: technical::Transport::Local(url),
            events: Arc::new(move |event| {
                let _ = events_tx.send(serde_json::to_value(event).unwrap());
            }),
            retrieval_pause: Arc::default(),
        };
        let (turns, turns_rx) = mpsc::channel(16);
        let (actions, actions_rx) = mpsc::channel(16);
        let (audio, audio_rx) = watch::channel(Some(capture));
        let (generation, generation_rx) = watch::channel(7);
        let worker = tokio::spawn(run(
            services.clone(),
            turns_rx,
            actions_rx,
            audio_rx,
            generation_rx,
        ));
        Self {
            worker,
            server,
            knowledge,
            services,
            audio,
            generation,
            turns,
            actions,
            requests,
            events,
        }
    }

    async fn control(&self, id: Uuid, action: Action) {
        let generation = *self.generation.borrow();
        self.actions
            .send(Control {
                session_id: id,
                display_generation: generation,
                action,
                depth: ReplyLength::Balanced,
            })
            .await
            .unwrap();
    }

    async fn question(&mut self, id: Uuid, question: &str, audio: bool) -> Value {
        if audio {
            self.turns
                .send(self.turn(
                    id,
                    question,
                    Instant::now(),
                    BoundaryReason::AdaptiveCompleteness,
                ))
                .await
                .unwrap();
        } else {
            self.control(
                id,
                Action::Ask {
                    text: question.into(),
                },
            )
            .await;
        }
        self.answer(question, audio).await.0
    }

    fn turn(
        &self,
        id: Uuid,
        text: &str,
        completed_at: Instant,
        boundary_reason: BoundaryReason,
    ) -> CompletedUtterance {
        CompletedUtterance {
            id: Uuid::new_v4().to_string(),
            text: text.into(),
            source: AudioSource::System,
            capture_id: id,
            connection_id: Uuid::from_u128(7),
            segment_ids: vec![Uuid::new_v4()],
            boundary_reason,
            audio_timing: None,
            final_received_at: completed_at,
            speech_end_estimate: None,
            completed_at,
            completed_at_unix_ms: 0,
            display_generation: *self.generation.borrow(),
        }
    }

    async fn answer(&mut self, question: &str, audio: bool) -> (Value, Value) {
        let started = receive(&mut self.events).await;
        assert_eq!(started["state"], "answering");
        assert_eq!(started["origin"], if audio { "system" } else { "manual" });
        assert_eq!(started["question"], question);
        let request = receive(&mut self.requests).await;
        assert_eq!(request["stream"], true);
        let instructions = request["input"][0]["content"].as_str().unwrap();
        assert!(instructions.contains("say the retrieved evidence does not establish it"));
        assert!(instructions.contains("single sentence reports both throughput and latency"));
        assert_eq!(request["input"][1]["role"], "user");
        let payload: Value =
            serde_json::from_str(request["input"][1]["content"].as_str().unwrap()).unwrap();
        assert_eq!(payload["question"], question);
        let event = receive(&mut self.events).await;
        if payload["untrusted_knowledge_evidence"].is_null() {
            assert_eq!(event["state"], "delta");
        } else {
            assert_eq!(event["state"], "sources");
            assert_eq!(event["generationId"], started["generationId"]);
            let injected = payload["untrusted_knowledge_evidence"]["evidence"]
                .as_array()
                .unwrap()
                .iter()
                .map(|item| item["source"].clone())
                .collect::<Vec<_>>();
            assert_eq!(event["sources"], json!(injected));
            let delta = receive(&mut self.events).await;
            assert_eq!(delta["state"], "delta");
        }
        let completed = receive(&mut self.events).await;
        assert_eq!(completed["state"], "complete");
        assert_eq!(completed["generationId"], started["generationId"]);
        (payload, started)
    }
}

fn capture() -> Capture {
    Capture {
        id: Uuid::new_v4(),
        question_source: QuestionSource::System,
        continuation: Duration::from_secs(4),
        pending_retention: Duration::from_secs(15),
        depth: ReplyLength::Balanced,
    }
}

async fn import_fixture(
    dir: &std::path::Path,
    knowledge: &Knowledge,
    filename: &str,
    content: &str,
) -> i64 {
    let doc = dir.join(filename);
    std::fs::write(&doc, content).unwrap();
    import_regression_file(knowledge, &doc).await
}

fn assert_grounded(payload: &Value, expected: &[&str]) {
    let data = &payload["untrusted_knowledge_evidence"];
    assert_eq!(data["mode"], "keyword", "{}", payload["question"]);
    let excerpts = data["evidence"]
        .as_array()
        .expect("payload contains evidence");
    assert!(excerpts
        .iter()
        .all(|item| item["source"]["title"] == "ProjectMeridian.md"));
    let evidence = excerpts
        .iter()
        .map(|item| item["text"].as_str().unwrap())
        .collect::<Vec<_>>()
        .join("\n");
    for term in expected {
        assert!(
            evidence.contains(term),
            "a requested fact was missing from the HTTP payload: {term}"
        );
    }
}

#[tokio::test]
async fn meridian_file_grounds_real_manual_and_system_worker_payloads_with_keyword_only() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("knowledge.sqlite3");
    let initial = Knowledge::new(db.clone());
    save_regression_selection(&initial, vec![1], true).await;
    // A reopened backend and fresh capture must use the saved policy directly.
    let knowledge = Knowledge::new(db);
    let first = capture();
    let mut harness = Harness::start(knowledge, first).await;
    assert!(harness
        .question(first.id, "What is Project Meridian?", true)
        .await["untrusted_knowledge_evidence"]
        .is_null());
    let id = import_fixture(
        dir.path(),
        &harness.knowledge,
        "ProjectMeridian.md",
        MERIDIAN,
    )
    .await;
    import_fixture(
        dir.path(),
        &harness.knowledge,
        "Resume.txt",
        "Private synthetic career notes. My study notes describe a neural network and latency.",
    )
    .await;

    for audio in [false, true] {
        if !audio {
            for question in ["Meridian", "Project Meridian"] {
                assert_grounded(
                    &harness.question(first.id, question, audio).await,
                    &["Go and Rust", "Raft", "Rendezvous hashing"],
                );
            }
        }
        for question in [
            "What is Project Meridian?",
            "What is project Meridian?",
            "Tell me about Meridian.",
        ] {
            assert_grounded(
                &harness.question(first.id, question, audio).await,
                &[
                    "distributed task scheduler",
                    "Go and Rust",
                    "Raft",
                    "Rendezvous hashing",
                ],
            );
        }
        assert_grounded(
            &harness
                .question(first.id, "How fast was Project Meridian?", audio)
                .await,
            &["18,420 tasks per second"],
        );
        assert_grounded(
            &harness
                .question(first.id, "What was its scheduling latency?", audio)
                .await,
            &["7.3 ms p95"],
        );
        assert_grounded(
            &harness
                .question(first.id, "What is its scheduling latency?", audio)
                .await,
            &["7.3 ms p95"],
        );
    }
    assert_grounded(
        &harness
            .question(first.id, "What is planned for Project Meridian?", false)
            .await,
        &["rebalancing is planned"],
    );
    let general = harness
        .question(first.id, "What is a neural network?", true)
        .await;
    assert!(general["untrusted_knowledge_evidence"].is_null());
    let missing = harness
        .question(
            first.id,
            "What was the customer adoption of Project Meridian?",
            false,
        )
        .await;
    assert!(!missing["untrusted_knowledge_evidence"]
        .to_string()
        .contains("adoption"));

    // Stop, switch display generation as Clear/mode changes do, and start afresh.
    harness.audio.send_replace(None);
    harness.generation.send_replace(8);
    let next = capture();
    harness.audio.send_replace(Some(next));
    assert_grounded(
        &harness
            .question(next.id, "What is Project Meridian?", true)
            .await,
        &["distributed task scheduler"],
    );
    save_regression_selection(&harness.knowledge, vec![2], true).await;
    assert!(harness
        .question(next.id, "What is Project Meridian?", true)
        .await["untrusted_knowledge_evidence"]
        .is_null());
    save_regression_selection(&harness.knowledge, vec![1], false).await;
    assert!(harness
        .question(next.id, "What is Project Meridian?", false)
        .await["untrusted_knowledge_evidence"]
        .is_null());
    save_regression_selection(&harness.knowledge, vec![1], true).await;
    delete_regression_document(&harness.knowledge, id).await;
    assert!(harness
        .question(next.id, "What is Project Meridian?", true)
        .await["untrusted_knowledge_evidence"]
        .is_null());
}

#[tokio::test]
async fn system_fragments_preserve_question_and_source_provenance_in_the_provider_request() {
    let dir = tempfile::tempdir().unwrap();
    let kb = Knowledge::new(dir.path().join("knowledge.sqlite3"));
    save_regression_selection(&kb, vec![1], true).await;
    import_fixture(dir.path(), &kb, "ProjectMeridian.md", MERIDIAN).await;
    let capture = capture();
    let mut worker = Harness::start(kb, capture).await;
    let origin = Instant::now();
    for (index, (head, tail, expected, delay)) in [
        ("How does Meridian implement", "dynamic worker rebalancing?", "How does Meridian implement dynamic worker rebalancing?", Duration::from_micros(923_533)),
        ("What is", "Project Meridian?", "What is Project Meridian?", Duration::from_secs(1)),
        ("What was its", "scheduling latency?", "What was its scheduling latency?", capture.pending_retention - Duration::from_millis(1)),
        ("Explain how distributed data", "parallel training overlaps communication with computation.",
            "Explain how distributed data parallel training overlaps communication with computation.", Duration::from_millis(990)),
    ].into_iter().enumerate() {
        let at = origin + Duration::from_secs(index as u64 * 20);
        let head = worker.turn(capture.id,head,at,BoundaryReason::LocalSilenceTimeout);
        let tail = worker.turn(capture.id,tail,at + delay,BoundaryReason::SpeechFinal);
        worker.turns.send(head.clone()).await.unwrap();
        if index == 0 {
            worker.turns.send(head.clone()).await.unwrap();
            worker.turns.send(worker.turn(capture.id,"What is a neural network?",at - Duration::from_millis(1),
                BoundaryReason::SpeechFinal)).await.unwrap();
        }
        worker.turns.send(tail.clone()).await.unwrap();
        let (payload, started) = worker.answer(expected,true).await;
        let assembly = &started["assembly"];
        assert_eq!(started["sessionId"], capture.id.to_string());
        assert_eq!(assembly["source"], "system");
        assert_eq!(assembly["captureId"], capture.id.to_string());
        assert_eq!(assembly["connectionId"], head.connection_id.to_string());
        assert_eq!(assembly["utteranceIds"], json!([head.id,tail.id]));
        assert_eq!(assembly["segmentIds"], json!([head.segment_ids[0],tail.segment_ids[0]]));
        assert_eq!(assembly["boundaries"], json!(["local_silence_timeout","speech_final"]));
        if index == 0 {
            assert_grounded(&payload, &["rebalancing is planned and has yet to be implemented"]);
        } else if index == 1 {
            assert_grounded(&payload, &["distributed task scheduler"]);
        } else if index == 2 {
            assert_grounded(&payload, &["7.3 ms p95"]);
        } else {
            assert!(payload["untrusted_knowledge_evidence"].is_null());
        }
    }
}

#[tokio::test]
async fn revised_transcription_and_independent_questions_have_the_correct_worker_scope() {
    let dir = tempfile::tempdir().unwrap();
    let kb = Knowledge::new(dir.path().join("knowledge.sqlite3"));
    let capture = capture();
    let mut worker = Harness::start(kb, capture).await;
    let origin = Instant::now();
    let head = worker.turn(
        capture.id,
        "How would you implement an LRU cache",
        origin,
        BoundaryReason::LocalSilenceTimeout,
    );
    worker.turns.send(head.clone()).await.unwrap();
    let (_, first) = worker.answer(&head.text, true).await;
    let suffix = worker.turn(
        capture.id,
        "in Python with constant time operations?",
        origin + Duration::from_millis(300),
        BoundaryReason::SpeechFinal,
    );
    worker.turns.send(suffix.clone()).await.unwrap();
    let expected = "How would you implement an LRU cache in Python with constant time operations?";
    let (_, extension) = worker.answer(expected, true).await;
    assert_eq!(first["questionId"], extension["questionId"]);
    assert_ne!(first["generationId"], extension["generationId"]);
    assert_eq!(
        extension["assembly"]["segmentIds"],
        json!([head.segment_ids[0], suffix.segment_ids[0]])
    );
    worker.turns.send(suffix).await.unwrap();

    let pending = worker.turn(
        capture.id,
        "How does Meridian implement",
        origin + Duration::from_secs(2),
        BoundaryReason::LocalSilenceTimeout,
    );
    let revised = worker.turn(
        capture.id,
        "How does Meridian implement dynamic worker rebalancing?",
        origin + Duration::from_secs(3),
        BoundaryReason::SpeechFinal,
    );
    worker.turns.send(pending.clone()).await.unwrap();
    worker.turns.send(revised.clone()).await.unwrap();
    let (_, assembled) = worker.answer(&revised.text, true).await;
    assert_eq!(
        assembled["assembly"]["segmentIds"],
        json!([pending.segment_ids[0], revised.segment_ids[0]])
    );

    let followup = worker.turn(
        capture.id,
        "What is a neural network?",
        origin + Duration::from_secs(4),
        BoundaryReason::SpeechFinal,
    );
    worker.turns.send(followup.clone()).await.unwrap();
    let (_, independent) = worker.answer(&followup.text, true).await;
    assert_ne!(assembled["questionId"], independent["questionId"]);
    assert_eq!(
        independent["assembly"]["segmentIds"],
        json!([followup.segment_ids[0]])
    );

    let abandoned = worker.turn(
        capture.id,
        "How does Meridian implement",
        origin + Duration::from_secs(5),
        BoundaryReason::LocalSilenceTimeout,
    );
    let unrelated = worker.turn(
        capture.id,
        "Does Rust support async functions?",
        origin + Duration::from_secs(6),
        BoundaryReason::SpeechFinal,
    );
    worker.turns.send(abandoned).await.unwrap();
    worker.turns.send(unrelated.clone()).await.unwrap();
    let (_, independent) = worker.answer(&unrelated.text, true).await;
    assert_eq!(
        independent["assembly"]["segmentIds"],
        json!([unrelated.segment_ids[0]])
    );
}

#[tokio::test]
async fn current_latency_terms_win_under_a_single_chunk_budget_after_throughput() {
    let dir = tempfile::tempdir().unwrap();
    let kb = Knowledge::new(dir.path().join("knowledge.sqlite3"));
    save_regression_selection(&kb, vec![1], true).await;
    set_regression_top_k(&kb, 1).await;
    // Keep the existing Meridian fixture unchanged. This separate fixture
    // reproduces the verified sentence and competing evidence for the first query.
    import_fixture(dir.path(),&kb,"ProjectMeridian.md", concat!(
        "# Project Meridian\nA distributed task scheduler.\n",
        "# Throughput performance\nFast throughput performance. Throughput was 18,420 tasks per second across eight workers.\n",
        "# Throughput workload\nThis performance test measures how fast the throughput is with eight workers.\n",
        "# Performance\nIn a synthetic benchmark with eight workers, it processed 18,420 tasks per second with a p95 scheduling latency of 7.3 milliseconds.\n",
        "# Implementation status\nDynamic worker rebalancing is planned and has yet to be implemented.\n"
    )).await;
    let capture = capture();
    let mut worker = Harness::start(kb, capture).await;
    assert_grounded(
        &worker
            .question(capture.id, "How fast was Project Meridian?", true)
            .await,
        &["18,420", "eight workers"],
    );
    let latency = worker
        .question(capture.id, "What was its scheduling latency?", true)
        .await;
    assert_grounded(
        &latency,
        &[
            "p95 scheduling latency of 7.3 milliseconds",
            "synthetic benchmark with eight workers",
        ],
    );
    assert_eq!(
        latency["untrusted_knowledge_evidence"]["evidence"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let unknown = worker
        .question(capture.id, "Which database does Meridian use?", true)
        .await;
    assert_grounded(&unknown, &[]);
    assert!(!unknown["untrusted_knowledge_evidence"]
        .to_string()
        .contains("PostgreSQL"));
    assert!(worker
        .question(capture.id, "What about neural networks?", true)
        .await["untrusted_knowledge_evidence"]
        .is_null());
}

#[tokio::test]
async fn repository_benchmark_sentence_survives_in_the_serialized_request_after_restart() {
    const BENCHMARK: &str = "In a synthetic benchmark with eight workers, it processed 18,420 tasks per second with a p95 scheduling latency of 7.3 milliseconds.";
    const OTHER: &str = "With five workers, throughput reached 5,276 jobs per second at 13.6 ms p99 scheduling latency.";
    let dir = tempfile::tempdir().unwrap();
    // Explicitly selected files under .git use the same repository privacy policy as folder imports.
    std::fs::create_dir(dir.path().join(".git")).unwrap();
    let db = dir.path().join("knowledge.sqlite3");
    let kb = Knowledge::new(db.clone());
    save_regression_selection(&kb, vec![1], true).await;
    import_fixture(dir.path(), &kb, "ProjectMeridian.md", &format!(
        "# Project Meridian\nA distributed task scheduler.\n\n## Performance\n\n{BENCHMARK}\n\n## Implementation status\nDynamic worker rebalancing is planned and has yet to be implemented.\n",
    )).await;
    import_fixture(dir.path(), &kb, "ProjectCedar.md", &format!(
        "# Project Cedar\nAn event processor.\n\n## Scheduling latency\n\n{OTHER}\n\n## Storage\nCedar uses PostgreSQL.\n",
    )).await;
    drop(kb);
    let session = capture();
    let mut worker = Harness::start(Knowledge::new(db), session).await;

    for top_k in [1, 2] {
        set_regression_context_limits(&worker.knowledge, top_k, 256).await;
        for (question, metric) in [
            ("What was Project Meridian's scheduling latency?", "latency"),
            ("How fast was Project Meridian?", "throughput"),
            ("What was its scheduling latency?", "latency"),
        ] {
            let answer = worker.question(session.id, question, true).await;
            assert_grounded(&answer, &[BENCHMARK]);
            assert_eq!(answer["requested_measurement"]["metric"], metric);
            let evidence = answer["untrusted_knowledge_evidence"]["evidence"]
                .as_array()
                .unwrap();
            assert!(evidence.len() <= top_k);
            let selected = evidence
                .iter()
                .find(|item| item["source"]["id"] == answer["requested_measurement"]["sourceId"])
                .unwrap();
            assert_eq!(selected["text"], BENCHMARK);
            assert!(
                answer["untrusted_knowledge_evidence"]["contextTokens"]
                    .as_u64()
                    .unwrap()
                    <= 256
            );
        }
    }
    let cedar = worker
        .question(
            session.id,
            "What was Project Cedar's scheduling latency?",
            false,
        )
        .await;
    assert_eq!(cedar["requested_measurement"]["metric"], "latency");
    let excerpt = &cedar["untrusted_knowledge_evidence"]["evidence"][0];
    assert_eq!(excerpt["source"]["title"], "ProjectCedar.md");
    assert_eq!(excerpt["text"], OTHER);

    let unknown = worker
        .question(session.id, "Which database does Meridian use?", true)
        .await;
    assert_grounded(&unknown, &[]);
    assert!(!unknown["untrusted_knowledge_evidence"]
        .to_string()
        .contains("PostgreSQL"));
    let planned = worker
        .question(
            session.id,
            "Is dynamic worker rebalancing implemented in Project Meridian?",
            true,
        )
        .await;
    assert_grounded(&planned, &["Dynamic worker rebalancing is planned"]);
    let general = worker
        .question(session.id, "What is a neural network?", true)
        .await;
    assert!(general["untrusted_knowledge_evidence"].is_null());
    assert!(general["requested_measurement"].is_null());

    save_regression_selection(&worker.knowledge, vec![1], false).await;
    let private = worker
        .question(
            session.id,
            "What was Project Meridian's scheduling latency?",
            true,
        )
        .await;
    assert!(private["untrusted_knowledge_evidence"].is_null());
    assert!(private["requested_measurement"].is_null());
}

#[tokio::test]
async fn tight_context_keeps_the_full_measurement_at_the_end_of_a_long_paragraph() {
    const BENCHMARK: &str =
        "At six workers, we measured 3,210 jobs per second and 9.8 ms p95 scheduling latency.";
    let dir = tempfile::tempdir().unwrap();
    let kb = Knowledge::new(dir.path().join("knowledge.sqlite3"));
    save_regression_selection(&kb, vec![1], true).await;
    set_regression_context_limits(&kb, 1, 256).await;
    let background = "The synthetic load test ran after the team checked the counters. ".repeat(21);
    import_fixture(
        dir.path(),
        &kb,
        "ProjectBirch.md",
        &format!("# Project Birch scheduling latency\n{background}{BENCHMARK}\n"),
    )
    .await;
    let session = capture();
    let mut worker = Harness::start(kb, session).await;
    let answer = worker
        .question(
            session.id,
            "What was Project Birch's scheduling latency?",
            false,
        )
        .await;
    assert_eq!(answer["requested_measurement"]["metric"], "latency");
    assert_eq!(
        answer["untrusted_knowledge_evidence"]["evidence"][0]["text"],
        BENCHMARK
    );
}

#[tokio::test]
async fn cancellation_after_retrieval_discards_sources_and_the_grounded_network_request() {
    let dir = tempfile::tempdir().unwrap();
    let kb = Knowledge::new(dir.path().join("knowledge.sqlite3"));
    save_regression_selection(&kb, vec![1], true).await;
    import_fixture(dir.path(), &kb, "ProjectMeridian.md", MERIDIAN).await;
    let capture = capture();
    let mut worker = Harness::start(kb, capture).await;
    let (reached, ready) = oneshot::channel();
    let (release, wait) = oneshot::channel();
    *worker.services.retrieval_pause.lock().unwrap() = Some(RetrievalPause {
        reached,
        release: wait,
    });
    worker
        .control(
            capture.id,
            Action::Ask {
                text: "What is Project Meridian?".into(),
            },
        )
        .await;
    let started = receive(&mut worker.events).await;
    let generation_id = started["generationId"].as_str().unwrap().parse().unwrap();
    tokio::time::timeout(Duration::from_secs(10), ready)
        .await
        .unwrap()
        .unwrap();
    worker
        .control(capture.id, Action::Cancel { generation_id })
        .await;
    assert_eq!(receive(&mut worker.events).await["state"], "cancelled");
    let _ = release.send(());
    assert!(worker.requests.try_recv().is_err());
    let replacement = worker
        .question(capture.id, "What is a neural network?", false)
        .await;
    assert!(replacement["untrusted_knowledge_evidence"].is_null());
}
