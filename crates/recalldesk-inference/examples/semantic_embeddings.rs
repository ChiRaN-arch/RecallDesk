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
        let (status, tokens, values) = match tokenizer.encode(text, &cancellation) {
            Err(Error::InvalidRequest("tokenizer token limit")) => ("overlength", 0, Vec::new()),
            Err(error) => {
                eprintln!("preflight: {error:?}");
                ("failed", 0, Vec::new())
            }
            Ok(ids) if mode[0] == b'P' => ("preflight", ids.len(), Vec::new()),
            Ok(ids) => {
                let encoding = tokenizer
                    .encode_batch(&[text], &ledger, &cancellation)
                    .map_err(|e| format!("{e:?}"))?;
                match NativeRuntimeWorker::infer_minilm(
                    &package,
                    &encoding,
                    &ledger,
                    &cancellation,
                    Duration::from_secs(60),
                ) {
                    Ok(result) => ("ok", ids.len(), result.to_vec()),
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
