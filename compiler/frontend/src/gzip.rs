use diagnostics::{Code, Diagnostic};
use std::io::Read as _;

const fn crc_table() -> [u32; 256] {
    let mut table = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            if c & 1 == 1 {
                c = 0xEDB88320 ^ (c >> 1);
            } else {
                c >>= 1;
            }
            k += 1;
        }
        table[i] = c;
        i += 1;
    }
    table
}

static CRC_TABLE: [u32; 256] = crc_table();

pub fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for b in data {
        crc = CRC_TABLE[((crc ^ (*b as u32)) & 0xFF) as usize] ^ (crc >> 8);
    }
    crc ^ 0xFFFF_FFFF
}

pub fn compress_gzip(data: &[u8]) -> Vec<u8> {
    use std::io::Write as _;
    let mut encoder = flate2::GzBuilder::new()
        .mtime(0)
        .write(Vec::new(), flate2::Compression::best());
    let _ = encoder.write_all(data);
    encoder.finish().unwrap_or_default()
}

pub fn decompress_gzip(data: &[u8]) -> Result<Vec<u8>, Diagnostic> {
    if data.len() < 18 || data[0] != 0x1F || data[1] != 0x8B || data[2] != 8 {
        return Err(Diagnostic::new(Code::E108, "not a gzip archive".to_string()));
    }
    let mut decoder = flate2::read::GzDecoder::new(data);
    let mut out = Vec::new();
    decoder
        .read_to_end(&mut out)
        .map_err(|e| Diagnostic::new(Code::E108, format!("gzip decompress failed: {e}")))?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unhex(s: &str) -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    #[test]
    fn crc_known_vector() {
        assert_eq!(crc32(b"123456789"), 0xCBF43926);
    }

    #[test]
    fn roundtrip_cases() {
        let cases: Vec<Vec<u8>> = vec![
            Vec::new(),
            b"A".to_vec(),
            b"hello world, hello world, hello world, hello world!".to_vec(),
            (0..4096u32).map(|i| (i % 251) as u8).collect(),
            vec![7u8; 3000],
        ];
        for c in &cases {
            let g = compress_gzip(c);
            assert_eq!(&g[0..3], &[0x1F, 0x8B, 8]);
            assert_eq!(&g[4..8], &[0, 0, 0, 0]);
            assert_eq!(decompress_gzip(&g).unwrap(), *c);
            assert_eq!(compress_gzip(c), g);
        }
    }

    #[test]
    fn reads_fixed_huffman_streams_from_the_old_encoder() {
        let payload = b"hello gzip interop, hello hello hello! fixed and dynamic streams must both read.".repeat(3);
        let fixture = unhex("1f8b08000000000002ffcb48cdc9c95748afca2c50c8cc2b492dca2fd051c8008b21918a0a699915a9290a8979290a29957989b999c90ac52545a989b9c50ab9a5c5250a49f925190a407e8a5ec620370f00f85ce08ef0000000");
        assert_eq!(decompress_gzip(&fixture).unwrap(), payload);
    }

    #[test]
    fn rejects_bad_magic() {
        assert!(decompress_gzip(b"not gzip at all!!!!!").is_err());
    }

    #[test]
    fn rejects_bad_crc() {
        let mut g = compress_gzip(b"hello");
        let n = g.len();
        g[n - 8] ^= 0xFF;
        assert!(decompress_gzip(&g).is_err());
    }
}
