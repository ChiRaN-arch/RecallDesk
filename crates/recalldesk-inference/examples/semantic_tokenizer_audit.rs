//! Read-only benchmark diagnostic; no ORT session or filesystem commands.
#[cfg(debug_assertions)]
fn run() -> Result<(), Box<dyn std::error::Error>> {
    use recalldesk_inference::{
        Artifact, ArtifactStream, Cancellation, Error, OfflineArtifactSource, ResourceLedger,
        ResourceLedgerLimits, minilm, tokenizer::MiniLmTokenizer,
    };
    use std::{
        io::{Read, Write},
        path::PathBuf,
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
    let mut input = std::io::stdin().lock();
    loop {
        let mut header = [0; 4];
        if input.read(&mut header[..1])? == 0 {
            break;
        }
        input.read_exact(&mut header[1..])?;
        let size = u32::from_le_bytes(header) as usize;
        if size > 1 << 20 {
            return Err("audit input limit".into());
        }
        let mut bytes = vec![0; size];
        input.read_exact(&mut bytes)?;
        let text = std::str::from_utf8(&bytes)?;
        let encoding = tokenizer
            .encode_batch(&[text], &ledger, &cancellation)
            .map_err(|e| format!("{e:?}"))?;
        let counted = tokenizer
            .count_with_offsets(text, &cancellation)
            .map_err(|e| format!("{e:?}"))?;
        if encoding.input_ids[0][..counted.count]
            != std::iter::once(101)
                .chain(counted.offsets.iter().map(|offset| offset.id))
                .chain(std::iter::once(102))
                .collect::<Vec<_>>()
        {
            return Err("counted token IDs differ from encoded IDs".into());
        }
        println!(
            "{{\"input_ids\":{:?},\"attention_mask\":{:?},\"token_type_ids\":{:?}}}",
            encoding.input_ids[0], encoding.attention_mask[0], encoding.token_type_ids[0]
        );
        std::io::stdout().flush()?;
    }
    Ok(())
}

fn main() {
    #[cfg(debug_assertions)]
    if let Err(error) = run() {
        eprintln!("tokenizer audit: {error}");
        std::process::exit(1);
    }
    #[cfg(not(debug_assertions))]
    std::process::exit(2);
}
