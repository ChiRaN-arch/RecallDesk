//! Benchmark-only pipe adapter. Every embedding uses the accepted contained worker.
#[cfg(all(windows, feature = "onnx-runtime", debug_assertions))]
fn run() -> Result<(), Box<dyn std::error::Error>> {
    use recalldesk_inference::{
        Artifact, ArtifactStream, Cancellation, Error, NativeRuntimeWorker, OfflineArtifactSource,
        ResourceLedger, ResourceLedgerLimits, minilm, tokenizer::MiniLmTokenizer,
    };
    use std::{
        io::{Read, Write},
        path::PathBuf,
        time::Duration,
    };
    struct Source(PathBuf);
    impl OfflineArtifactSource for Source {
        fn open(&self, artifact: &Artifact) -> Result<ArtifactStream, Error> {
            Ok(ArtifactStream {
                name: artifact.name.clone(),
                reader: Box::new(
                    std::fs::File::open(self.0.join(&artifact.name))
                        .map_err(|_| Error::ArtifactRejected)?,
                ),
            })
        }
    }
    let ledger =
        ResourceLedger::new(ResourceLedgerLimits::default()).map_err(|e| format!("{e:?}"))?;
    let cancellation = Cancellation::default();
    let package = minilm::prepare(
        &Source(
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../../target/model-acquisition/sentence-transformers--all-MiniLM-L6-v2"),
        ),
        &ledger,
        &cancellation,
    )
    .map_err(|e| format!("{e:?}"))?;
    let tokenizer = MiniLmTokenizer::from_verified(&package, &ledger, &cancellation)
        .map_err(|e| format!("{e:?}"))?;
    let baseline = ledger
        .snapshot()
        .map_err(|e| format!("{e:?}"))?
        .current_total;
    println!("RDBENCH1\tready\t0\t[]");
    std::io::stdout().flush()?;
    let mut input = std::io::stdin().lock();
    loop {
        let mut mode = [0];
        if input.read(&mut mode)? == 0 {
            break;
        }
        if !matches!(mode[0], b'P' | b'E') {
            return Err("invalid benchmark mode".into());
        }
        let mut header = [0; 4];
        input.read_exact(&mut header)?;
        let size = u32::from_le_bytes(header) as usize;
        if size > 1 << 20 {
            return Err("benchmark input byte limit".into());
        }
        let mut text = vec![0; size];
        input.read_exact(&mut text)?;
        let text = std::str::from_utf8(&text)?;
        let tokenizer_timer = std::time::Instant::now();
        let encoded = tokenizer.encode(text, &cancellation);
        let tokenizer_ns = tokenizer_timer
            .elapsed()
            .as_nanos()
            .min(u128::from(u64::MAX)) as u64;
        let (status, tokens, values) = match encoded {
            Err(Error::InvalidRequest("tokenizer token limit")) => ("overlength", 0, Vec::new()),
            Err(error) => {
                eprintln!("preflight: {error:?}");
                ("failed", 0, Vec::new())
            }
            Ok(ids) if mode[0] == b'P' => ("preflight", ids.len(), Vec::new()),
            Ok(ids) => {
                let tensor_timer = std::time::Instant::now();
                let encoding = tokenizer
                    .encode_batch(&[text], &ledger, &cancellation)
                    .map_err(|e| format!("{e:?}"))?;
                let tensor_ns = tensor_timer.elapsed().as_nanos().min(u128::from(u64::MAX)) as u64;
                #[cfg(not(feature = "test-hooks"))]
                let _ = (tokenizer_ns, tensor_ns);
                match NativeRuntimeWorker::infer_minilm(
                    &package,
                    &encoding,
                    &ledger,
                    &cancellation,
                    Duration::from_secs(60),
                ) {
                    Ok(result) => {
                        #[cfg(feature = "test-hooks")]
                        {
                            let mut profile = result.timing_profile().clone();
                            profile.adapter = vec![
                            recalldesk_inference::phase_timing::Record {
                                phase: recalldesk_inference::phase_timing::Phase::AdapterTokenizer,
                                elapsed_ns: tokenizer_ns.max(1),
                            },
                            recalldesk_inference::phase_timing::Record {
                                phase: recalldesk_inference::phase_timing::Phase::AdapterTensorAdmission,
                                elapsed_ns: tensor_ns.max(1),
                            },
                        ];
                            profile
                                .validate(profile.request_id)
                                .map_err(|e| format!("timing profile: {e:?}"))?;
                            let display =
                                |records: &[recalldesk_inference::phase_timing::Record]| {
                                    records
                                        .iter()
                                        .map(|record| {
                                            format!("{}:{}", record.phase as u16, record.elapsed_ns)
                                        })
                                        .collect::<Vec<_>>()
                                        .join(",")
                                };
                            eprintln!(
                                "RDTIME1\t{}\t{}\t{}\t{}",
                                profile.request_id,
                                display(&profile.parent),
                                display(&profile.adapter),
                                display(&profile.worker)
                            );
                        }
                        ("ok", ids.len(), result.to_vec())
                    }
                    Err(Error::CleanupUnconfirmed) => {
                        return Err("contained cleanup unconfirmed; stop benchmark".into());
                    }
                    Err(error) => {
                        eprintln!("inference: {error:?}");
                        ("failed", ids.len(), Vec::new())
                    }
                }
            }
        };
        if ledger
            .snapshot()
            .map_err(|e| format!("{e:?}"))?
            .current_total
            != baseline
        {
            return Err("benchmark reservation leak".into());
        }
        // Only this prefix is protocol; icacls diagnostics may also use stdout.
        println!("RDBENCH1\t{status}\t{tokens}\t{values:?}");
        std::io::stdout().flush()?;
    }
    drop(tokenizer);
    drop(package);
    if ledger
        .snapshot()
        .map_err(|e| format!("{e:?}"))?
        .current_total
        .0
        != 0
    {
        return Err("final reservation leak".into());
    }
    Ok(())
}

fn main() {
    #[cfg(all(windows, feature = "onnx-runtime", debug_assertions))]
    {
        if let Err(error) = run() {
            eprintln!("benchmark adapter: {error}");
            std::process::exit(1);
        }
    }
    #[cfg(not(all(windows, feature = "onnx-runtime", debug_assertions)))]
    {
        eprintln!("benchmark requires Windows debug onnx-runtime; release remains denied");
        std::process::exit(2);
    }
}
