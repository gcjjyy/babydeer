//! The examples in fixtures/wavpack/README.md include data after the audio.
#![cfg(feature = "full")]

use std::{io::Read, sync::Arc};

use babydeer_core::{
    Ctx, Engine, Entry, Error, ErrorCode,
    format::{Input, OpenOptions},
    reader::{Flow, Selection},
};

const WAVES: &[u8] = include_bytes!("fixtures/wavpack/waves.zipx");

fn read(bytes: &[u8]) -> Vec<(String, Result<Vec<u8>, ErrorCode>)> {
    let ctx = Ctx::default();
    let mut archive = Engine::new(babydeer_zip::handlers())
        .open_input(
            Input::from_source(Arc::new(bytes.to_vec()), "waves.zipx"),
            &OpenOptions::default(),
            &ctx,
        )
        .unwrap();
    let mut files = Vec::new();
    let mut sink = |entry: &Entry, input: &mut dyn Read| {
        let mut output = Vec::new();
        let result = input
            .read_to_end(&mut output)
            .map(|_| output)
            .map_err(|e| Error::from(e).code());
        files.push((entry.path.clone(), result));
        Ok(Flow::Continue)
    };
    archive
        .read_entries(&Selection::All, &ctx, &mut sink)
        .unwrap();
    files
}

#[test]
fn method_97_preserves_headers_samples_and_trailers() {
    let files = read(WAVES);
    assert_eq!(files.len(), 6);
    for (name, result) in files {
        let bytes = result.unwrap_or_else(|error| panic!("{name}: {error:?}"));
        assert!(bytes.starts_with(b"RIFF"));
        assert!(bytes.ends_with(b"INFOclassic\0"));
        let data = &bytes[44..bytes.len() - 20];
        match name.as_str() {
            "mono.wav" => assert_eq!(data, (0..99).chain([0]).collect::<Vec<_>>()),
            "trio.wav" => assert_eq!(
                data,
                (0i16..29)
                    .flat_map(|n| [901 * n - 9500, 9876 - 109 * n, 201 * n - 99])
                    .flat_map(i16::to_le_bytes)
                    .collect::<Vec<_>>()
            ),
            "wide.wav" => assert_eq!(
                data,
                (0i32..30)
                    .flat_map(|n| [8347299 * n - 87323, 17493 * n - 543210])
                    .flat_map(i32::to_le_bytes)
                    .collect::<Vec<_>>()
            ),
            "float.wav" => assert_eq!(
                data,
                [
                    0u32, 0x80000000, 0x7f800000, 0x7fc00001, 1, 0x7fffff, 0xff800000, 0xffffffff,
                    0x3f800000, 0xbe800000
                ]
                .map(u32::to_le_bytes)
                .concat()
            ),
            "surround.wav" => assert_eq!(
                data,
                (1i32..=5)
                    .flat_map(|n| (0..16).map(move |ch| 4933 * n * (ch / 2 - 4)))
                    .flat_map(|x| x.to_le_bytes().into_iter().take(3))
                    .collect::<Vec<_>>()
            ),
            "silence.wav" => assert_eq!(data, vec![0; 44100 * 4]),
            _ => panic!("unexpected file"),
        }
    }
}

#[test]
fn a_bad_block_is_local_to_one_file() {
    let mut broken = WAVES.to_vec();
    let first = broken.windows(4).position(|w| w == b"wvpk").unwrap();
    broken[first + 28] ^= 1;
    let files = read(&broken);
    assert_eq!(files[0].1, Err(ErrorCode::ChecksumMismatch));
    assert!(files[1..].iter().all(|(_, data)| data.is_ok()));
}
