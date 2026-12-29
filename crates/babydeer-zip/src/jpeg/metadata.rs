//! JPEG marker segments, tables, frame geometry and scan layout.
//! Adapted from [unpackio](https://github.com/bwhitn/unpackio/tree/b70a5e23e75c83f045593e2106a26d9f62b2245f)
//! and [XArchive](https://github.com/horsicq/XArchive/tree/c17ca22a2ae75f1d6f97d0a56725655c49b97295),
//! MIT. See mod.rs and THIRD-PARTY-NOTICES.md.

use super::{Control, format_error};
use babydeer_core::{Error, Result};

#[derive(Clone, Copy, Default)]
pub(super) struct HuffCode {
    pub(super) code: u16,
    pub(super) length: u8,
}

#[derive(Clone, Copy, Default)]
pub(super) struct Component {
    identifier: u8,
    pub(super) horizontal_factor: usize,
    pub(super) vertical_factor: usize,
    pub(super) quant_index: usize,
}

#[derive(Clone, Copy, Default)]
pub(super) struct ScanComponent {
    pub(super) component: Component,
    pub(super) dc_table: usize,
    pub(super) ac_table: usize,
}

pub(super) struct Metadata {
    pub(super) quant_tables: [[u16; 64]; 4],
    quant_present: [bool; 4],
    pub(super) huff_codes: [[[HuffCode; 256]; 4]; 2],
    huff_present: [[bool; 4]; 2],
    sampling: (usize, usize),
    height: usize,
    width: usize,
    num_components: usize,
    components: [Component; 4],
    pub(super) horizontal_mcus: usize,
    pub(super) vertical_mcus: usize,
    pub(super) num_scan_components: usize,
    pub(super) scan_components: [ScanComponent; 4],
    pub(super) restart_interval: usize,
    pub(super) frame_seen: bool,
}

impl Default for Metadata {
    fn default() -> Self {
        Self {
            quant_tables: [[0; 64]; 4],
            quant_present: [false; 4],
            huff_codes: [[[HuffCode::default(); 256]; 4]; 2],
            huff_present: [[false; 4]; 2],
            sampling: (1, 1),
            height: 0,
            width: 0,
            num_components: 0,
            components: [Component::default(); 4],
            horizontal_mcus: 0,
            vertical_mcus: 0,
            num_scan_components: 0,
            scan_components: [ScanComponent::default(); 4],
            restart_interval: 0,
            frame_seen: false,
        }
    }
}

pub(super) enum MetadataResult {
    Scan,
    End,
}

fn parse_u16_be(bytes: &[u8], offset: usize) -> Result<u16> {
    let end = offset
        .checked_add(2)
        .ok_or_else(|| format_error("WinZip JPEG metadata offset overflows"))?;
    let pair = <[u8; 2]>::try_from(
        bytes
            .get(offset..end)
            .ok_or_else(|| format_error("truncated WinZip JPEG metadata"))?,
    )
    .map_err(|_| format_error("truncated WinZip JPEG metadata"))?;
    Ok(u16::from_be_bytes(pair))
}

fn segment_end(bytes: &[u8], offset: usize) -> Result<usize> {
    let size = usize::from(parse_u16_be(bytes, offset)?);
    if size < 2 {
        return Err(format_error("WinZip JPEG marker segment is too short"));
    }
    let end = offset
        .checked_add(size)
        .ok_or_else(|| format_error("WinZip JPEG marker segment overflows"))?;
    if end > bytes.len() {
        return Err(format_error("truncated WinZip JPEG marker segment"));
    }
    Ok(end)
}

fn next_marker(bytes: &[u8], mut offset: usize, control: &mut Control<'_>) -> Result<(u8, usize)> {
    if bytes.get(offset).copied() != Some(0xff) {
        return Err(format_error(
            "WinZip JPEG metadata marker prefix is missing",
        ));
    }
    while bytes.get(offset).copied() == Some(0xff) {
        control.checkpoint(1)?;
        offset = offset
            .checked_add(1)
            .ok_or_else(|| format_error("WinZip JPEG metadata offset overflows"))?;
    }
    let marker = *bytes
        .get(offset)
        .ok_or_else(|| format_error("truncated WinZip JPEG metadata marker"))?;
    if marker == 0x00 || marker == 0xff {
        return Err(format_error("invalid WinZip JPEG metadata marker"));
    }
    Ok((
        marker,
        offset
            .checked_add(1)
            .ok_or_else(|| format_error("WinZip JPEG metadata offset overflows"))?,
    ))
}

pub(super) fn parse_metadata(
    metadata: &mut Metadata,
    bytes: &[u8],
    control: &mut Control<'_>,
) -> Result<MetadataResult> {
    let mut offset = 0_usize;
    loop {
        let (marker, data_offset) = next_marker(bytes, offset, control)?;
        offset = data_offset;
        match marker {
            0xd8 => {}
            // Section 5.3 includes all bytes beyond EOI in this bundle.
            0xd9 => return Ok(MetadataResult::End),
            0xc4 => offset = parse_dht(metadata, bytes, offset)?,
            0xdb => offset = parse_dqt(metadata, bytes, offset)?,
            0xdd => {
                let end = segment_end(bytes, offset)?;
                if end.checked_sub(offset) != Some(4) {
                    return Err(format_error("WinZip JPEG DRI segment has an invalid size"));
                }
                let value_offset = offset
                    .checked_add(2)
                    .ok_or_else(|| format_error("WinZip JPEG DRI offset overflows"))?;
                metadata.restart_interval = usize::from(parse_u16_be(bytes, value_offset)?);
                offset = end;
            }
            0xc0 | 0xc1 => offset = parse_sof(metadata, bytes, offset, marker)?,
            0xda => {
                let end = parse_sos(metadata, bytes, offset)?;
                if end != bytes.len() {
                    return Err(format_error("WinZip JPEG SOS bundle has trailing metadata"));
                }
                return Ok(MetadataResult::Scan);
            }
            0xc2..=0xcf if !matches!(marker, 0xc4 | 0xc8 | 0xcc) => {
                return Err(Error::unsupported_method(
                    "non-sequential WinZip JPEG frame",
                ));
            }
            0x01 | 0xd0..=0xd7 => {
                return Err(format_error(
                    "standalone marker is invalid in WinZip JPEG metadata",
                ));
            }
            _ => offset = segment_end(bytes, offset)?,
        }
        control.checkpoint((offset - data_offset) as u64 + 1)?;
    }
}

fn parse_dht(metadata: &mut Metadata, bytes: &[u8], offset: usize) -> Result<usize> {
    let end = segment_end(bytes, offset)?;
    let mut position = offset
        .checked_add(2)
        .ok_or_else(|| format_error("WinZip JPEG DHT offset overflows"))?;
    if position == end {
        return Err(format_error("WinZip JPEG DHT segment is empty"));
    }
    while position < end {
        let descriptor = *bytes
            .get(position)
            .ok_or_else(|| format_error("truncated WinZip JPEG DHT descriptor"))?;
        position = position
            .checked_add(1)
            .ok_or_else(|| format_error("WinZip JPEG DHT offset overflows"))?;
        let class = usize::from(descriptor >> 4);
        let index = usize::from(descriptor & 0x0f);
        if class > 1 || index >= 4 {
            return Err(format_error(
                "WinZip JPEG Huffman table selector is invalid",
            ));
        }
        let counts_end = position
            .checked_add(16)
            .ok_or_else(|| format_error("WinZip JPEG DHT count range overflows"))?;
        let counts = bytes
            .get(position..counts_end)
            .ok_or_else(|| format_error("truncated WinZip JPEG Huffman counts"))?;
        position = counts_end;
        let total = counts.iter().try_fold(0_usize, |sum, count| {
            sum.checked_add(usize::from(*count))
                .ok_or_else(|| format_error("WinZip JPEG Huffman symbol count overflows"))
        })?;
        if total == 0 || total > 256 {
            return Err(format_error("WinZip JPEG Huffman symbol count is invalid"));
        }
        let symbols_end = position
            .checked_add(total)
            .ok_or_else(|| format_error("WinZip JPEG Huffman symbol range overflows"))?;
        let symbols = bytes
            .get(position..symbols_end)
            .ok_or_else(|| format_error("truncated WinZip JPEG Huffman symbols"))?;
        let table = metadata
            .huff_codes
            .get_mut(class)
            .and_then(|tables| tables.get_mut(index))
            .ok_or_else(|| format_error("WinZip JPEG Huffman table is out of range"))?;
        table.fill(HuffCode::default());
        let mut seen = [false; 256];
        let mut code = 0_u32;
        let mut symbol_position = 0_usize;
        for (length_index, count) in counts.iter().copied().enumerate() {
            let length = length_index
                .checked_add(1)
                .ok_or_else(|| format_error("WinZip JPEG Huffman length overflows"))?;
            let count = usize::from(count);
            let limit =
                1_u32
                    .checked_shl(u32::try_from(length).map_err(|_| {
                        format_error("WinZip JPEG Huffman length is not representable")
                    })?)
                    .ok_or_else(|| format_error("WinZip JPEG Huffman code limit overflows"))?;
            let after = code
                .checked_add(
                    u32::try_from(count).map_err(|_| {
                        format_error("WinZip JPEG Huffman count is not representable")
                    })?,
                )
                .ok_or_else(|| format_error("WinZip JPEG Huffman code overflows"))?;
            if after > limit {
                return Err(format_error("WinZip JPEG Huffman table is oversubscribed"));
            }
            for _ in 0..count {
                let symbol = usize::from(
                    *symbols
                        .get(symbol_position)
                        .ok_or_else(|| format_error("truncated WinZip JPEG Huffman symbols"))?,
                );
                symbol_position = symbol_position
                    .checked_add(1)
                    .ok_or_else(|| format_error("WinZip JPEG symbol offset overflows"))?;
                if *seen
                    .get(symbol)
                    .ok_or_else(|| format_error("WinZip JPEG Huffman symbol is out of range"))?
                {
                    return Err(format_error("WinZip JPEG Huffman table repeats a symbol"));
                }
                *seen
                    .get_mut(symbol)
                    .ok_or_else(|| format_error("WinZip JPEG Huffman symbol is out of range"))? =
                    true;
                *table
                    .get_mut(symbol)
                    .ok_or_else(|| format_error("WinZip JPEG Huffman symbol is out of range"))? =
                    HuffCode {
                        code: u16::try_from(code)
                            .map_err(|_| format_error("WinZip JPEG Huffman code is too wide"))?,
                        length: u8::try_from(length).map_err(|_| {
                            format_error("WinZip JPEG Huffman length is not representable")
                        })?,
                    };
                code = code
                    .checked_add(1)
                    .ok_or_else(|| format_error("WinZip JPEG Huffman code overflows"))?;
            }
            code = code
                .checked_shl(1)
                .ok_or_else(|| format_error("WinZip JPEG Huffman code overflows"))?;
        }
        position = symbols_end;
        *metadata
            .huff_present
            .get_mut(class)
            .and_then(|tables| tables.get_mut(index))
            .ok_or_else(|| format_error("WinZip JPEG Huffman table is out of range"))? = true;
    }
    if position != end {
        return Err(format_error("WinZip JPEG DHT segment has trailing bytes"));
    }
    Ok(end)
}

fn parse_dqt(metadata: &mut Metadata, bytes: &[u8], offset: usize) -> Result<usize> {
    let end = segment_end(bytes, offset)?;
    let mut position = offset
        .checked_add(2)
        .ok_or_else(|| format_error("WinZip JPEG DQT offset overflows"))?;
    if position == end {
        return Err(format_error("WinZip JPEG DQT segment is empty"));
    }
    while position < end {
        let descriptor = *bytes
            .get(position)
            .ok_or_else(|| format_error("truncated WinZip JPEG DQT descriptor"))?;
        position = position
            .checked_add(1)
            .ok_or_else(|| format_error("WinZip JPEG DQT offset overflows"))?;
        let precision = descriptor >> 4;
        let index = usize::from(descriptor & 0x0f);
        if index >= 4 || precision > 1 {
            return Err(format_error(
                "WinZip JPEG quantization table selector is invalid",
            ));
        }
        let width = if precision == 0 { 1_usize } else { 2_usize };
        let table_bytes = 64_usize
            .checked_mul(width)
            .ok_or_else(|| format_error("WinZip JPEG quantization table size overflows"))?;
        let table_end = position
            .checked_add(table_bytes)
            .ok_or_else(|| format_error("WinZip JPEG quantization table range overflows"))?;
        if table_end > end {
            return Err(format_error("truncated WinZip JPEG quantization table"));
        }
        for coefficient in 0..64_usize {
            let value_offset = coefficient
                .checked_mul(width)
                .and_then(|value| position.checked_add(value))
                .ok_or_else(|| format_error("WinZip JPEG quantization offset overflows"))?;
            let value = if width == 1 {
                u16::from(
                    *bytes
                        .get(value_offset)
                        .ok_or_else(|| format_error("truncated WinZip JPEG quantization table"))?,
                )
            } else {
                parse_u16_be(bytes, value_offset)?
            };
            if value == 0 {
                return Err(format_error(
                    "WinZip JPEG quantization values must be nonzero",
                ));
            }
            *metadata
                .quant_tables
                .get_mut(index)
                .and_then(|table| table.get_mut(coefficient))
                .ok_or_else(|| format_error("WinZip JPEG quantization index is out of range"))? =
                value;
        }
        *metadata
            .quant_present
            .get_mut(index)
            .ok_or_else(|| format_error("WinZip JPEG quantization index is out of range"))? = true;
        position = table_end;
    }
    Ok(end)
}

fn parse_sof(metadata: &mut Metadata, bytes: &[u8], offset: usize, marker: u8) -> Result<usize> {
    let end = segment_end(bytes, offset)?;
    let size = end
        .checked_sub(offset)
        .ok_or_else(|| format_error("WinZip JPEG SOF size underflows"))?;
    if size < 11 {
        return Err(format_error("WinZip JPEG SOF segment is too short"));
    }
    let bits_offset = offset
        .checked_add(2)
        .ok_or_else(|| format_error("WinZip JPEG SOF precision offset overflows"))?;
    let bits = *bytes
        .get(bits_offset)
        .ok_or_else(|| format_error("truncated WinZip JPEG SOF precision"))?;
    if (marker == 0xc0 && bits != 8) || (marker == 0xc1 && !matches!(bits, 8 | 12)) {
        return Err(Error::unsupported_method(format!(
            "{bits}-bit sequential WinZip JPEG"
        )));
    }
    let height_offset = offset
        .checked_add(3)
        .ok_or_else(|| format_error("WinZip JPEG SOF height offset overflows"))?;
    let width_offset = offset
        .checked_add(5)
        .ok_or_else(|| format_error("WinZip JPEG SOF width offset overflows"))?;
    let count_offset = offset
        .checked_add(7)
        .ok_or_else(|| format_error("WinZip JPEG component-count offset overflows"))?;
    let height = usize::from(parse_u16_be(bytes, height_offset)?);
    let width = usize::from(parse_u16_be(bytes, width_offset)?);
    let count = usize::from(
        *bytes
            .get(count_offset)
            .ok_or_else(|| format_error("truncated WinZip JPEG component count"))?,
    );
    if width == 0 || height == 0 || !(1..=4).contains(&count) {
        return Err(format_error("WinZip JPEG frame geometry is invalid"));
    }
    let expected = 8_usize
        .checked_add(
            count
                .checked_mul(3)
                .ok_or_else(|| format_error("WinZip JPEG SOF component size overflows"))?,
        )
        .ok_or_else(|| format_error("WinZip JPEG SOF size overflows"))?;
    if size != expected {
        return Err(format_error("WinZip JPEG SOF segment has an invalid size"));
    }
    let mut max_horizontal = 1_usize;
    let mut max_vertical = 1_usize;
    let mut identifiers = [false; 256];
    for component_index in 0..count {
        let base = component_index
            .checked_mul(3)
            .and_then(|value| value.checked_add(8))
            .and_then(|value| offset.checked_add(value))
            .ok_or_else(|| format_error("WinZip JPEG component offset overflows"))?;
        let identifier = *bytes
            .get(base)
            .ok_or_else(|| format_error("truncated WinZip JPEG component"))?;
        let identifier_state = identifiers
            .get_mut(usize::from(identifier))
            .ok_or_else(|| format_error("WinZip JPEG component identifier is out of range"))?;
        if *identifier_state {
            return Err(format_error(
                "WinZip JPEG frame repeats a component identifier",
            ));
        }
        *identifier_state = true;
        let factors_offset = base
            .checked_add(1)
            .ok_or_else(|| format_error("WinZip JPEG sampling-factor offset overflows"))?;
        let factors = *bytes
            .get(factors_offset)
            .ok_or_else(|| format_error("truncated WinZip JPEG sampling factors"))?;
        let horizontal_factor = usize::from(factors >> 4);
        let vertical_factor = usize::from(factors & 0x0f);
        let quant_offset = base
            .checked_add(2)
            .ok_or_else(|| format_error("WinZip JPEG quantization-selector offset overflows"))?;
        let quant_index = usize::from(
            *bytes
                .get(quant_offset)
                .ok_or_else(|| format_error("truncated WinZip JPEG quantization selector"))?,
        );
        if !(1..=4).contains(&horizontal_factor)
            || !(1..=4).contains(&vertical_factor)
            || quant_index >= 4
        {
            return Err(format_error("WinZip JPEG component parameters are invalid"));
        }
        *metadata
            .components
            .get_mut(component_index)
            .ok_or_else(|| format_error("WinZip JPEG component index is out of range"))? =
            Component {
                identifier,
                horizontal_factor,
                vertical_factor,
                quant_index,
            };
        max_horizontal = max_horizontal.max(horizontal_factor);
        max_vertical = max_vertical.max(vertical_factor);
    }
    metadata.sampling = (max_horizontal, max_vertical);
    metadata.height = height;
    metadata.width = width;
    metadata.num_components = count;
    metadata.frame_seen = true;
    Ok(end)
}

fn parse_sos(metadata: &mut Metadata, bytes: &[u8], offset: usize) -> Result<usize> {
    if !metadata.frame_seen {
        return Err(format_error("WinZip JPEG scan precedes its frame header"));
    }
    let end = segment_end(bytes, offset)?;
    let size = end
        .checked_sub(offset)
        .ok_or_else(|| format_error("WinZip JPEG SOS size underflows"))?;
    let count_offset = offset
        .checked_add(2)
        .ok_or_else(|| format_error("WinZip JPEG scan-count offset overflows"))?;
    let count = usize::from(
        *bytes
            .get(count_offset)
            .ok_or_else(|| format_error("truncated WinZip JPEG scan component count"))?,
    );
    if !(1..=metadata.num_components).contains(&count) {
        return Err(format_error("WinZip JPEG scan component count is invalid"));
    }
    let expected = 6_usize
        .checked_add(
            count
                .checked_mul(2)
                .ok_or_else(|| format_error("WinZip JPEG SOS component size overflows"))?,
        )
        .ok_or_else(|| format_error("WinZip JPEG SOS size overflows"))?;
    if size != expected {
        return Err(format_error("WinZip JPEG SOS segment has an invalid size"));
    }
    let mut selected = [false; 4];
    let (max_h, max_v) = metadata.sampling;
    // SOF bounds each dimension to 65535 and sampling factors to 1..=4.
    metadata.horizontal_mcus = metadata.width.div_ceil(8 * max_h);
    metadata.vertical_mcus = metadata.height.div_ceil(8 * max_v);
    for scan_index in 0..count {
        let base = scan_index
            .checked_mul(2)
            .and_then(|value| value.checked_add(3))
            .and_then(|value| offset.checked_add(value))
            .ok_or_else(|| format_error("WinZip JPEG scan-component offset overflows"))?;
        let identifier = *bytes
            .get(base)
            .ok_or_else(|| format_error("truncated WinZip JPEG scan component"))?;
        let frame_components = metadata
            .components
            .get(..metadata.num_components)
            .ok_or_else(|| format_error("WinZip JPEG component range is out of bounds"))?;
        let component_index = frame_components
            .iter()
            .position(|component| component.identifier == identifier)
            .ok_or_else(|| format_error("WinZip JPEG scan references an unknown component"))?;
        let selection = selected
            .get_mut(component_index)
            .ok_or_else(|| format_error("WinZip JPEG component index is out of range"))?;
        if *selection {
            return Err(format_error("WinZip JPEG scan repeats a component"));
        }
        *selection = true;
        let selectors_offset = base
            .checked_add(1)
            .ok_or_else(|| format_error("WinZip JPEG Huffman-selector offset overflows"))?;
        let selectors = *bytes
            .get(selectors_offset)
            .ok_or_else(|| format_error("truncated WinZip JPEG Huffman selectors"))?;
        let dc_table = usize::from(selectors >> 4);
        let ac_table = usize::from(selectors & 0x0f);
        let component = *metadata
            .components
            .get(component_index)
            .ok_or_else(|| format_error("WinZip JPEG component index is out of range"))?;
        // In a separate scan each MCU is just one 8 x 8 block of the
        // selected component, even for a subsampled colour frame.
        let mut component = component;
        if count == 1 {
            metadata.horizontal_mcus =
                (metadata.width * component.horizontal_factor).div_ceil(8 * max_h);
            metadata.vertical_mcus =
                (metadata.height * component.vertical_factor).div_ceil(8 * max_v);
            component.horizontal_factor = 1;
            component.vertical_factor = 1;
        }
        let dc_present = metadata
            .huff_present
            .first()
            .and_then(|tables| tables.get(dc_table))
            .copied()
            == Some(true);
        let ac_present = metadata
            .huff_present
            .get(1)
            .and_then(|tables| tables.get(ac_table))
            .copied()
            == Some(true);
        let quant_present =
            metadata.quant_present.get(component.quant_index).copied() == Some(true);
        if dc_table >= 4 || ac_table >= 4 || !dc_present || !ac_present || !quant_present {
            return Err(format_error("WinZip JPEG scan references a missing table"));
        }
        *metadata
            .scan_components
            .get_mut(scan_index)
            .ok_or_else(|| format_error("WinZip JPEG scan index is out of range"))? =
            ScanComponent {
                component,
                dc_table,
                ac_table,
            };
    }
    let spectral = offset
        .checked_add(3)
        .and_then(|value| value.checked_add(count.checked_mul(2)?))
        .ok_or_else(|| format_error("WinZip JPEG spectral selector offset overflows"))?;
    let spectral_end = spectral
        .checked_add(3)
        .ok_or_else(|| format_error("WinZip JPEG spectral selector range overflows"))?;
    if bytes.get(spectral..spectral_end) != Some(&[0, 63, 0]) {
        return Err(Error::unsupported_method("non-sequential WinZip JPEG scan"));
    }
    metadata.num_scan_components = count;
    Ok(end)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn separate_colour_scans_use_component_dimensions() {
        let mut meta = Metadata::default();
        // 17 x 19 pixels sampled 4:2:0. The Y scan occupies 3 x 3 blocks.
        let sof = [
            0, 17, 8, 0, 19, 0, 17, 3, 1, 0x22, 0, 2, 0x11, 0, 3, 0x11, 0,
        ];
        parse_sof(&mut meta, &sof, 0, 0xc0).unwrap();
        meta.quant_present[0] = true;
        meta.huff_present[0][0] = true;
        meta.huff_present[1][0] = true;
        for (id, n) in [(1, 3), (2, 2), (3, 2)] {
            parse_sos(&mut meta, &[0, 8, 1, id, 0, 0, 63, 0], 0).unwrap();
            assert_eq!((meta.horizontal_mcus, meta.vertical_mcus), (n, n));
        }
    }
}
