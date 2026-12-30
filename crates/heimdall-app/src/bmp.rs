//! Minimal 24-bit BMP encoder (bottom-up BGR, row-padded) shared by the
//! camera diagnostics and the calibration frame capture.

/// Encodes an RGB buffer (row-major, top-down) as a BMP file image.
pub fn encode_bmp_rgb(rgb: &[u8], width: usize, height: usize) -> Vec<u8> {
    let row_stride = (width * 3 + 3) & !3;
    let pixel_size = row_stride * height;
    let file_size = 54 + pixel_size;
    let mut out = Vec::with_capacity(file_size);
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&(file_size as u32).to_le_bytes());
    out.extend_from_slice(&0_u32.to_le_bytes());
    out.extend_from_slice(&54_u32.to_le_bytes());
    out.extend_from_slice(&40_u32.to_le_bytes());
    out.extend_from_slice(&(width as i32).to_le_bytes());
    out.extend_from_slice(&(height as i32).to_le_bytes());
    out.extend_from_slice(&1_u16.to_le_bytes());
    out.extend_from_slice(&24_u16.to_le_bytes());
    out.extend_from_slice(&0_u32.to_le_bytes());
    out.extend_from_slice(&(pixel_size as u32).to_le_bytes());
    out.extend_from_slice(&2835_i32.to_le_bytes());
    out.extend_from_slice(&2835_i32.to_le_bytes());
    out.extend_from_slice(&0_u32.to_le_bytes());
    out.extend_from_slice(&0_u32.to_le_bytes());
    for y in (0..height).rev() {
        for x in 0..width {
            let index = (y * width + x) * 3;
            out.push(rgb[index + 2]);
            out.push(rgb[index + 1]);
            out.push(rgb[index]);
        }
        for _ in (width * 3)..row_stride {
            out.push(0);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bmp_encoder_writes_header_and_bottom_up_padded_bgr() {
        // 2x2 image, red/green/blue/white
        let rgb: Vec<u8> = vec![
            255, 0, 0, // (0,0) red
            0, 255, 0, // (1,0) green
            0, 0, 255, // (0,1) blue
            255, 255, 255, // (1,1) white
        ];
        let bmp = encode_bmp_rgb(&rgb, 2, 2);
        assert_eq!(&bmp[0..2], b"BM");
        let file_size = u32::from_le_bytes(bmp[2..6].try_into().unwrap());
        // width 2 -> row 6 bytes -> padded to 8; 8*2 pixels + 54 header
        assert_eq!(file_size, 54 + 16);
        assert_eq!(u32::from_le_bytes(bmp[18..22].try_into().unwrap()), 2);
        // bottom row (y=1) comes first: blue, white
        assert_eq!(&bmp[54..57], &[255, 0, 0]);
        assert_eq!(&bmp[57..60], &[255, 255, 255]);
        assert_eq!(bmp[62], 0); // row padding
    }
}
