//! Input without any sense, which decoders have to survive.

use babydeer_codecs::{lzms, lzx, quantum, xpress};
use babydeer_core::testing::Rng;

/// Random bytes, some of which are the same as those before, so that there are long codes,
/// short ones, and none at all.
fn noise(rng: &mut Rng, len: usize) -> Vec<u8> {
    let mut noise = rng.bytes(len);
    for _ in 0..rng.below(6) {
        let from = rng.below(len);
        let end = (from + rng.below(200)).min(len);
        let byte = [0, 0x11, 0xff, 0x80][rng.below(4)];
        noise[from..end].fill(byte);
    }
    noise
}

#[test]
fn images() {
    let mut rng = Rng(1);
    let mut solid = lzms::ChunkDecoder::new();
    let mut fast = xpress::ChunkDecoder::new();
    for round in 0..600 {
        let len = 4 + rng.below(3000);
        let input = noise(&mut rng, len);
        let bits = 15 + round % 7;
        let size = 1 + rng.below(1 << bits);
        let mut out = vec![0; size];
        let _ = solid.unpack(&input[..len & !1], size, &mut out);
        let begin = rng.below(size + 1);
        let _ = solid.unpack(&input[..len & !1], size, &mut out[..begin]);
        let _ = lzx::ChunkDecoder::new(bits as u32)
            .unwrap()
            .unpack(&input, &mut out);
        let size = size.min(xpress::MAX_CHUNK_LEN);
        let _ = fast.unpack(&input, &mut out[..size]);
    }
}

#[test]
fn cabinets() {
    let mut rng = Rng(2);
    for round in 0..600 {
        let bits = 15 + round % 7;
        let mut lzx = lzx::Decoder::new(bits).unwrap();
        let mut quantum = quantum::Decoder::new(bits - 5).unwrap();
        for _ in 0..4 {
            let len = 1 + rng.below(3000);
            let input = noise(&mut rng, len);
            let size = 1 + rng.below(lzx::FRAME_LEN);
            let _ = lzx.frame(&input, size);
            let _ = quantum.frame(&input, size);
            let _ = lzx::unpack_interval(bits, &input, 0, 4 * size);
        }
    }
}
