//! QR 码生成——qrcode crate 纯 Rust，输出 egui ColorImage
//! ECC level M（屏扫容错足够）；UI 层负责纹理缓存（内容只随地址变化）

/// 生成 QR 的 egui 图像——黑模块/白底，缩放由 UI 层纹理过滤处理
pub fn qr_image(content: &str) -> Option<egui::ColorImage> {
    let code = qrcode::QrCode::with_error_correction_level(content.as_bytes(), qrcode::EcLevel::M).ok()?;
    let w = code.width();
    let colors = code.to_colors();
    // egui 0.38：pixels 私有——一次性构建完整 vec（黑模块/白底）
    let pixels: Vec<egui::Color32> = colors
        .iter()
        .map(|c| if *c == qrcode::Color::Dark { egui::Color32::BLACK } else { egui::Color32::WHITE })
        .collect();
    Some(egui::ColorImage::new([w, w], pixels))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qr_generates() {
        let img = qr_image("http://192.168.1.5:8741/").expect("QR 生成");
        assert!(img.width() >= 21, "QR 至少 21 模块: {}", img.width());
        assert_eq!(img.width(), img.height(), "QR 必为正方形");
        // 必须含黑白两色（非全空）——egui 0.38 经索引访问
        let (w, h) = (img.width(), img.height());
        let mut has_black = false;
        let mut has_white = false;
        for y in 0..h {
            for x in 0..w {
                if img[(x, y)] == egui::Color32::BLACK { has_black = true; }
                if img[(x, y)] == egui::Color32::WHITE { has_white = true; }
            }
        }
        assert!(has_black && has_white);
    }

    #[test]
    fn qr_empty_input_no_panic() {
        // 空内容也应给出合法码（QR 标准允许空 payload）或 None——总之不 panic。
        // 最小断言（v1.0.12 P2）：非空输入必须产码——钉住 qr_image 真实契约而非仅 smoke
        assert!(qr_image("https://retrovid.local/x").is_some(), "非空输入必须产出二维码");
        let _ = qr_image("");
    }
}
