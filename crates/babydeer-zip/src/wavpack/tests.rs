use babydeer_core::{CancelToken, ErrorCode, Limits};

use super::*;

fn entry(name: &[u8]) -> (&'static [u8], u64) {
    let zip = include_bytes!("../../tests/fixtures/wavpack/waves.zipx");
    let pos = zip.windows(name.len()).position(|s| s == name).unwrap();
    let mut fields = Fields(&zip[pos - 12..]);
    let packed = fields.u32().unwrap() as usize;
    let size = u64::from(fields.u32().unwrap());
    let data = pos + name.len();
    (&zip[data..data + packed], size)
}

fn decode(bytes: &[u8], size: u64, ctx: &Ctx) -> Result<Vec<u8>> {
    let mut reader = Decoder::new(bytes, size, ctx)?;
    let mut output = Vec::new();
    reader.read_to_end(&mut output)?;
    Ok(output)
}

#[test]
fn short_or_inconsistent_streams_fail() {
    let (bytes, size) = entry(b"mono.wav");
    let ctx = Ctx::default();
    for end in 0..bytes.len() {
        assert!(decode(&bytes[..end], size, &ctx).is_err(), "end at {end}");
    }
    for size in [0, size - 1, size + 1, u64::MAX] {
        assert!(decode(bytes, size, &ctx).is_err());
    }
    for (field, code) in [
        (4, ErrorCode::Corrupt),
        (8, ErrorCode::UnsupportedMethod),
        (20, ErrorCode::Corrupt),
    ] {
        let mut bad = bytes.to_vec();
        bad[field..field + 4].fill(0xff);
        assert_eq!(decode(&bad, size, &ctx).unwrap_err().code(), code);
    }
    let mut hybrid = bytes.to_vec();
    hybrid[24] |= 8;
    assert_eq!(
        decode(&hybrid, size, &ctx).unwrap_err().code(),
        ErrorCode::UnsupportedMethod
    );
}

#[test]
fn handles_split_riff_headers_and_implicit_padding() {
    let ctx = Ctx::default();
    let (bytes, size) = entry(b"mono.wav");
    let mut expected = decode(bytes, size, &ctx).unwrap();
    let (audio, trailer) = bytes.split_at(188);
    let mut split = Vec::new();
    let mut add = |source: &[u8], tag: [u8; 2], data: &[u8]| {
        let mut header = source[..32].to_vec();
        header[4..8].copy_from_slice(&(26 + data.len() as u32).to_le_bytes());
        split.extend_from_slice(&header);
        split.extend_from_slice(&tag);
        split.extend_from_slice(data);
    };
    // Move the first 16 bytes of the WAV header into a metadata-only block.
    add(trailer, [0x21, 8], &audio[34..50]);
    add(audio, [0x21, 14], &audio[50..]);
    // Omit both the WAV and metadata padding bytes of the original trailer.
    add(trailer, [0x22, 10], &trailer[35..55]);
    assert_eq!(decode(&split, size, &ctx).unwrap(), expected);
    // A file without any trailer still needs its padding byte.
    split.truncate(split.len() - 54);
    expected.truncate(expected.len() - 20);
    let riff_size = ((size - 28) as u32).to_le_bytes();
    expected[4..8].copy_from_slice(&riff_size);
    split[38..42].copy_from_slice(&riff_size);
    assert_eq!(decode(&split, size - 20, &ctx).unwrap(), expected);
}

#[test]
fn checks_the_block_and_the_final_audio_digest() {
    let ctx = Ctx::default();
    let (bytes, size) = entry(b"silence.wav");
    let mut damaged = bytes.to_vec();
    *damaged.last_mut().unwrap() ^= 1;
    assert_eq!(
        decode(&damaged, size, &ctx).unwrap_err().code(),
        ErrorCode::ChecksumMismatch
    );

    // In WavPack 4 the optional MD5 can appear alone after the last samples.
    let (bytes, size) = entry(b"mono.wav");
    let mut block = [0; 50];
    block[..4].copy_from_slice(b"wvpk");
    block[4] = 42;
    block[8..10].copy_from_slice(&0x407u16.to_le_bytes());
    block[32..34].copy_from_slice(&[0x26, 8]);
    let mut wrong = bytes.to_vec();
    wrong.extend_from_slice(&block);
    assert_eq!(
        decode(&wrong, size, &ctx).unwrap_err().code(),
        ErrorCode::ChecksumMismatch
    );
}

#[test]
fn checks_memory_and_cancellation_between_blocks() {
    let (bytes, size) = entry(b"silence.wav");
    let limits = Limits {
        max_decoder_memory: Some(128 * 1024),
        ..Limits::default()
    };
    let restricted = Ctx::builder().limits(limits).build();
    assert_eq!(
        decode(bytes, size, &restricted).unwrap_err().code(),
        ErrorCode::LimitExceeded
    );
    let cancel = CancelToken::new();
    let ctx = Ctx::builder().cancel(cancel.clone()).build();
    let mut decoder = Decoder::new(bytes, size, &ctx).unwrap();
    decoder.read_exact(&mut [0; 1]).unwrap();
    cancel.cancel();
    let mut output = Vec::new();
    let err = decoder.read_to_end(&mut output).unwrap_err();
    assert_eq!(Error::from(err).code(), ErrorCode::Cancelled);
    assert!(output.is_empty());
}

#[test]
fn changed_packet_fields_cannot_expand_the_announced_output() {
    let ctx = Ctx::default();
    for name in [
        "mono.wav",
        "trio.wav",
        "wide.wav",
        "float.wav",
        "surround.wav",
    ] {
        let (bytes, size) = entry(name.as_bytes());
        let mut changed = bytes.to_vec();
        for i in 0..changed.len() {
            for bit in 0..8 {
                changed[i] ^= 1 << bit;
                if let Ok(data) = decode(&changed, size, &ctx) {
                    assert_eq!(data.len() as u64, size);
                }
                changed[i] ^= 1 << bit;
            }
        }
    }
}
