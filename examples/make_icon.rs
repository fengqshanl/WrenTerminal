//! 生成 Wren 的应用图标（`installer/staging/wren.ico`）。
//!
//! 设计：圆角方形墨黑底 + 单一薄荷色提示符 chevron。
//!
//! 早期版本是「紫→青跨色相渐变 + 白 chevron + 状态点 + 薄荷横杠」，
//! 四个元素互相争重心，且白色 chevron 线宽 0.085 在 16px 下会糊成白块。
//! 现在只留一个视觉元素：任务栏图标真实尺寸约 16px，单元素是唯一不糊的选择。
//! 配色与 Wren 界面主体色一致（深墨底 + 薄荷强调色）。
//!
//! 所有尺寸都从同一份矢量描述超采样渲染，保证小尺寸也清晰。
//!
//! 用法：
//! ```text
//! cargo run --release --example make_icon -- installer/staging/wren.ico .workbuddy/icon-preview
//! ```

use std::fs;
use std::path::{Path, PathBuf};

/// 图标的逻辑设计（全部使用 0..1 的相对坐标）。
struct Design;

impl Design {
    /// 圆角半径。0.225 比旧版 0.235 略方一点，更贴近 Windows 11 的图标网格。
    const RADIUS: f32 = 0.225;
    /// 背景顶部色（墨蓝黑）。实际取色时在 TOP / BOTTOM 之间按 y 插值。
    const BG_TOP: [f32; 3] = [28.0, 36.0, 48.0];
    /// 背景底部色，比顶部更暗，形成极轻的纵向层次，避免纯色平板感。
    const BG_BOTTOM: [f32; 3] = [18.0, 23.0, 31.0];
    /// 强调色（薄荷绿）。与终端默认主题的 green 同族。
    const ACCENT: [f32; 3] = [91.0, 232.0, 176.0];
    /// 描边暗色，用于内侧一圈收边，保证浅色任务栏上轮廓不飘。
    const EDGE: [f32; 3] = [0.0, 0.0, 0.0];
    /// chevron 线宽（笔画直径）。旧版 0.085 偏粗，收到 0.062 后小尺寸更锐利。
    const PEN_W: f32 = 0.062;
    /// 内侧收边的宽度占比。
    const EDGE_W: f32 = 0.014;
    /// 提示符折线，单位相对坐标。相比旧版整体右移并收小，留出更多呼吸空间。
    const CHEVRON: [(f32, f32); 3] = [(0.335, 0.325), (0.525, 0.500), (0.335, 0.675)];
}

fn mix(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    let t = t.clamp(0.0, 1.0);
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
    ]
}

fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    if (edge1 - edge0).abs() < f32::EPSILON {
        return if x < edge0 { 0.0 } else { 1.0 };
    }
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// 圆角方形（squircle 近似）的有符号距离，单位为像素；<=0 表示在内部。
fn rounded_rect_sdf(x: f32, y: f32, size: f32, radius: f32) -> f32 {
    let half = size / 2.0;
    let cx = (x - half).abs();
    let cy = (y - half).abs();
    let qx = cx - (half - radius);
    let qy = cy - (half - radius);
    let outside = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
    outside + qx.max(qy).min(0.0) - radius
}

fn point_segment_distance(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let vx = bx - ax;
    let vy = by - ay;
    let wx = px - ax;
    let wy = py - ay;
    let len2 = vx * vx + vy * vy;
    let t = if len2 <= f32::EPSILON {
        0.0
    } else {
        ((wx * vx + wy * vy) / len2).clamp(0.0, 1.0)
    };
    let dx = wx - vx * t;
    let dy = wy - vy * t;
    (dx * dx + dy * dy).sqrt()
}

/// 计算单个采样点的颜色（RGBA，0..1）。
fn sample(x: f32, y: f32, size: f32) -> [f32; 4] {
    let s = size;
    let ny = y / s;

    let sdf = rounded_rect_sdf(x, y, s, Design::RADIUS * s);
    if sdf > 0.0 {
        return [0.0, 0.0, 0.0, 0.0];
    }

    // 背景：自上而下的极轻提亮，只有一个色相，不做跨色相渐变。
    let mut rgb = mix(Design::BG_BOTTOM, Design::BG_TOP, 1.0 - ny);

    // 内侧收边：贴边 1.4% 的一圈压暗，保证浅色任务栏上轮廓清晰。
    let edge_band = Design::EDGE_W * s;
    if sdf > -edge_band {
        let k = smoothstep(0.0, 1.0, (-sdf / edge_band).clamp(0.0, 1.0));
        rgb = mix(rgb, Design::EDGE, 0.32 * k);
    }

    // 提示符折线，唯一的前景元素。
    let pen = Design::PEN_W * s / 2.0;
    let mut chevron = f32::MAX;
    for pair in Design::CHEVRON.windows(2) {
        let (ax, ay) = (pair[0].0 * s, pair[0].1 * s);
        let (bx, by) = (pair[1].0 * s, pair[1].1 * s);
        chevron = chevron.min(point_segment_distance(x, y, ax, ay, bx, by));
    }
    if chevron <= pen {
        rgb = Design::ACCENT;
    }

    [rgb[0], rgb[1], rgb[2], 255.0]
}

/// 以超采样方式渲染一个尺寸，返回 RGBA8 像素。
fn render(size: u32) -> Vec<u8> {
    let samples = if size <= 64 {
        6
    } else if size <= 128 {
        4
    } else {
        3
    };
    let ss = size * samples;
    let s = size as f32;
    let mut out = vec![0u8; (size * size * 4) as usize];

    for oy in 0..size {
        for ox in 0..size {
            let mut acc = [0.0f32; 4];
            for sy in 0..samples {
                for sx in 0..samples {
                    // 在超采样网格中取中心点，再换算回设计坐标
                    let px = (ox * samples + sx) as f32 + 0.5;
                    let py = (oy * samples + sy) as f32 + 0.5;
                    let c = sample(px / ss as f32 * s, py / ss as f32 * s, s);
                    // 预乘 alpha 累积，避免边缘出现黑边
                    acc[0] += c[0] * c[3];
                    acc[1] += c[1] * c[3];
                    acc[2] += c[2] * c[3];
                    acc[3] += c[3];
                }
            }
            let n = (samples * samples) as f32;
            let alpha = acc[3] / n;
            let idx = ((oy * size + ox) * 4) as usize;
            if alpha > 0.0 {
                out[idx] = (acc[0] / acc[3]).round().clamp(0.0, 255.0) as u8;
                out[idx + 1] = (acc[1] / acc[3]).round().clamp(0.0, 255.0) as u8;
                out[idx + 2] = (acc[2] / acc[3]).round().clamp(0.0, 255.0) as u8;
            }
            out[idx + 3] = alpha.round().clamp(0.0, 255.0) as u8;
        }
    }
    out
}

fn encode_png(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    let mut buf = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut buf, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().expect("png header");
        writer.write_image_data(rgba).expect("png data");
    }
    buf
}

/// 组装 ICO（PNG 压缩条目，Vista 及以上原生支持）。
fn write_ico(path: &Path, images: &[(u32, Vec<u8>)]) -> std::io::Result<()> {
    let mut out = Vec::new();
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&(images.len() as u16).to_le_bytes());

    let mut offset = 6 + 16 * images.len();
    for (size, data) in images {
        let dim = if *size >= 256 { 0 } else { *size as u8 };
        out.push(dim);
        out.push(dim);
        out.push(0);
        out.push(0);
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&32u16.to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(offset as u32).to_le_bytes());
        offset += data.len();
    }
    for (_, data) in images {
        out.extend_from_slice(data);
    }
    fs::write(path, out)
}

fn main() {
    let mut args = std::env::args().skip(1);
    let ico_path = PathBuf::from(
        args.next()
            .unwrap_or_else(|| "installer/staging/wren.ico".to_string()),
    );
    let preview_dir = PathBuf::from(
        args.next()
            .unwrap_or_else(|| ".workbuddy/icon-preview".to_string()),
    );

    let sizes = [16u32, 20, 24, 32, 40, 48, 64, 96, 128, 256];
    let mut images = Vec::new();
    let mut previews = Vec::new();
    for size in sizes {
        let rgba = render(size);
        let png = encode_png(size, size, &rgba);
        if matches!(size, 16 | 24 | 32 | 48 | 256) {
            previews.push((size, png.clone()));
        }
        images.push((size, png));
    }

    if let Some(dir) = ico_path.parent() {
        let _ = fs::create_dir_all(dir);
    }
    write_ico(&ico_path, &images).expect("write ico");

    if fs::create_dir_all(&preview_dir).is_err() {
        eprintln!("无法创建预览目录 {}", preview_dir.display());
        return;
    }
    for (size, png) in &previews {
        let p = preview_dir.join(format!("wren-{size}.png"));
        let _ = fs::write(&p, png);
        println!("preview {}", p.display());
    }

    // 用运行时同一套 ICO 解析器读回，确保图标能被应用正确加载。
    let bytes = fs::read(&ico_path).expect("read ico");
    let dir = ico::IconDir::read(std::io::Cursor::new(bytes)).expect("valid ico");
    let best = dir
        .entries()
        .iter()
        .max_by_key(|e| e.width() * e.height())
        .expect("entry");
    let img = best.decode().expect("decode best entry");
    println!(
        "wrote {} ({} 张图，最大 {}x{})",
        ico_path.display(),
        dir.entries().len(),
        img.width(),
        img.height()
    );
}
