//! The files in the test archives. Those for the filters of RAR are computed so
//! that a program of this kind finds something to filter in them.

/// What a file of this name contains, in whatever folder it is.
pub fn content(path: &str) -> Vec<u8> {
    match path.rsplit('/').next().unwrap() {
        "notes.txt" | "copy.txt" | "hard.txt" => notes(),
        "code.bin" => code(),
        "arm.bin" => arm(),
        "itanium.bin" => itanium(),
        "sound.bin" => sound(),
        "picture.bin" => picture(),
        "한글.txt" => "안녕하세요\n".into(),
        "x.txt" => [&b"0123456789ab".repeat(10)[..112], b"012345678"].concat(),
        "v.txt" => b"two\n".to_vec(),
        "v.txt;1" => b"one\n".to_vec(),
        _ => Vec::new(),
    }
}

fn notes() -> Vec<u8> {
    let line = |n: u32| format!("{n} times {} is {}.\n", n + 7, n * (n + 7));
    (0..400).flat_map(|n| line(n).into_bytes()).collect()
}

/// Code for x86 processors with jumps and calls to eight functions.
fn code() -> Vec<u8> {
    let mut out = b"MZ".to_vec();
    for n in 0i32.. {
        if out.len() >= 24_000 {
            break;
        }
        let opcode = if n % 3 == 2 { 0xe9 } else { 0xe8 };
        out.extend([0x55, 0x89, 0xe5, 0x83, 0xec, (n % 5 * 8) as u8, opcode]);
        let distance = n * n % 8 * 3000 - out.len() as i32 - 4;
        out.extend(distance.to_le_bytes());
        out.extend([0xc9, 0xc3]);
    }
    out
}

/// The same for ARM processors, with an ELF header.
fn arm() -> Vec<u8> {
    let mut out = b"\x7fELF\x01\x01\x01".to_vec();
    out.resize(16, 0);
    out.extend([2, 0, 0x28, 0]);
    out.resize(52, 0);
    let mut n = 1;
    while out.len() < 24_000 {
        n = n * 75 % 65537;
        out.extend((0xe1a0_0000u32 + n % 4 * 0x1000 + n % 3).to_le_bytes());
        if n % 5 < 2 {
            let distance = (n % 8 * 700).wrapping_sub(out.len() as u32 / 4);
            out.extend((0xeb00_0000 | distance & 0xff_ffff).to_le_bytes());
        }
    }
    out
}

/// Bundles of the type MIB, in which the last instruction is a branch.
fn itanium() -> Vec<u8> {
    let mut n = 1u32;
    let bundle = |number: u32| {
        n = n * 75 % 65537;
        let distance = (n % 8 * 60).wrapping_sub(number) & 0xf_ffff;
        let bundle = 0x11 | u128::from(n % 7) << 5 | 5 << 124 | u128::from(distance) << 100;
        bundle.to_le_bytes()
    };
    (0..500).flat_map(bundle).collect()
}

/// Two channels of 16-bit samples.
fn sound() -> Vec<u8> {
    let sample = |n: i16| {
        let left = (n % 3000 - 1500).abs() * 7;
        [left.to_le_bytes(), (left / 2 - 1000).to_le_bytes()]
    };
    (0..5000).flat_map(sample).flatten().collect()
}

/// Rows of 100 pixels with three colours.
fn picture() -> Vec<u8> {
    let pixel = |(x, y): (u32, u32)| [x + y, 2 * x + 9, x + 2 * y];
    let pixels = (0..80).flat_map(|y| (0..100).map(move |x| (x, y)));
    pixels.flat_map(pixel).map(|c| c as u8).collect()
}
