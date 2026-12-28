//! The merged picture of an 8-bit RGB or grayscale PSD. Layers, masks and
//! optional spot channels are not interpreted. Adobe Photoshop File Formats
//! Specification, File Header and Image Data sections:
//! <https://www.adobe.com/devnet-apps/photoshop/fileformatashtml/>
use image::{DynamicImage, GrayImage, RgbImage};
use std::io::Read;

fn take<'a>(input: &mut &'a [u8], len: usize) -> Option<&'a [u8]> {
    let (value, rest) = input.split_at_checked(len)?;
    *input = rest;
    Some(value)
}

fn short(input: &mut &[u8]) -> Option<usize> {
    Some(u16::from_be_bytes(take(input, 2)?.try_into().ok()?).into())
}

fn long(input: &mut &[u8]) -> Option<usize> {
    usize::try_from(u32::from_be_bytes(take(input, 4)?.try_into().ok()?)).ok()
}

/// Each PackBits packet must fit entirely in its row.
fn row(mut input: &[u8], out: &mut Vec<u8>, width: usize) -> Option<()> {
    let end = out.len().checked_add(width)?;
    while let Some((&code, rest)) = input.split_first() {
        input = rest;
        match code {
            128 => (),
            0..=127 => {
                let n = usize::from(code) + 1;
                if n > end.checked_sub(out.len())? {
                    return None;
                }
                out.extend_from_slice(take(&mut input, n)?);
            }
            _ => {
                let n = 257 - usize::from(code);
                if n > end.checked_sub(out.len())? {
                    return None;
                }
                let (&pixel, rest) = input.split_first()?;
                input = rest;
                out.extend(std::iter::repeat_n(pixel, n));
            }
        }
    }
    (out.len() == end).then_some(())
}

pub(super) fn composite(mut data: &[u8]) -> Option<DynamicImage> {
    if take(&mut data, 4)? != b"8BPS" || short(&mut data)? != 1 {
        return None;
    }
    take(&mut data, 6)?;
    let channels = short(&mut data)?;
    let height = long(&mut data)?;
    let width = long(&mut data)?;
    let pixels = height.checked_mul(width)?;
    if !(1..=16_777_216).contains(&pixels)
        || width > 30_000
        || height > 30_000
        || short(&mut data)? != 8
    {
        return None;
    }
    let colors = match short(&mut data)? {
        1 => 1,
        3 => 3,
        _ => return None,
    };
    if !(colors..=56).contains(&channels) {
        return None;
    }
    for _ in 0..3 {
        let len = long(&mut data)?;
        take(&mut data, len)?;
    }
    let encoding = short(&mut data)?;
    let length = pixels.checked_mul(colors)?;
    let mut decoded = Vec::new();
    let planes = match encoding {
        0 => take(&mut data, length)?,
        1 => {
            let mut lengths = take(&mut data, height.checked_mul(channels)?.checked_mul(2)?)?;
            for _ in 0..height.checked_mul(colors)? {
                row(take(&mut data, short(&mut lengths)?)?, &mut decoded, width)?;
            }
            decoded.as_slice()
        }
        2 | 3 => {
            flate2::read::ZlibDecoder::new(data)
                .take(length as u64)
                .read_to_end(&mut decoded)
                .ok()?;
            if decoded.len() != length {
                return None;
            }
            if encoding == 3 {
                for row in decoded.chunks_exact_mut(width) {
                    let mut previous = 0u8;
                    for sample in row {
                        previous = previous.wrapping_add(*sample);
                        *sample = previous;
                    }
                }
            }
            decoded.as_slice()
        }
        _ => return None,
    };
    let (w, h) = (width as u32, height as u32);
    if colors == 1 {
        return GrayImage::from_raw(w, h, planes.to_vec()).map(Into::into);
    }
    let (red, rest) = planes.split_at_checked(pixels)?;
    let (green, blue) = rest.split_at_checked(pixels)?;
    let rgb = red
        .iter()
        .zip(green)
        .zip(blue)
        .flat_map(|((&r, &g), &b)| [r, g, b])
        .collect();
    RgbImage::from_raw(w, h, rgb).map(Into::into)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn grayscale_zip_prediction_restarts_at_each_row() {
        use std::io::Write;
        let mut data = [
            b"8BPS\0\x01".as_slice(),
            &[0; 6],
            &[0, 1, 0, 0, 0, 2, 0, 0, 0, 3, 0, 8, 0, 1],
            &[0; 12],
            &[0, 3],
        ]
        .concat();
        let mut encoder = flate2::write::ZlibEncoder::new(&mut data, flate2::Compression::fast());
        encoder.write_all(&[254, 3, 1, 6, 7, 8]).unwrap();
        encoder.finish().unwrap();
        assert_eq!(
            composite(&data).unwrap().to_luma8().as_raw(),
            &[254, 1, 2, 6, 13, 21]
        );
        data[14..18].copy_from_slice(&u32::MAX.to_be_bytes());
        assert!(composite(&data).is_none());
    }

    #[test]
    fn planar_rgb_and_packbits_rows_agree() {
        let header = [
            b"8BPS\0\x01".as_slice(),
            &[0; 6],
            &[0, 3, 0, 0, 0, 1, 0, 0, 0, 2, 0, 8, 0, 3],
            &[0; 12],
        ]
        .concat();
        let plain = [header.as_slice(), &[0, 0, 255, 255, 10, 22, 1, 2]].concat();
        let compressed = [
            header.as_slice(),
            &[0, 1, 0, 2, 0, 3, 0, 3, 255, 255, 1, 10, 22, 1, 1, 2],
        ]
        .concat();
        for bytes in [plain, compressed] {
            assert_eq!(
                composite(&bytes).unwrap().to_rgb8().as_raw(),
                &[255, 10, 1, 255, 22, 2]
            );
            for end in 0..bytes.len() {
                assert!(composite(&bytes[..end]).is_none());
            }
        }
        assert!(row(&[129, 0], &mut Vec::new(), 127).is_none());
        assert!(row(&[5, 0], &mut Vec::new(), 6).is_none());
    }
}
