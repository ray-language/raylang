//! Colores CSS para las piezas nativas de `std/ui` (ray-elements #546).
//!
//! La página de una app tiene sus colores como los calcula el webview: `rgb(…)`, `color(srgb …)`,
//! `color(display-p3 …)`, `oklch(…)`, `lab(…)`. Las funciones de color de `std/ui` (fondo, barra
//! de título, acento) solo aceptaban `#rrggbb`, así que cada cliente reimplementaba la
//! conversión en JavaScript. Aquí se entiende lo que un `getComputedStyle` puede devolver, más
//! las formas cortas que se escriben a mano, y se entrega sRGB de 8 bits, que es lo que usan los
//! tres escritorios y los dos shells.
//!
//! Lo que NO hace, a propósito:
//! - **gamut**: un color fuera de sRGB se recorta canal a canal (no hay mapeo perceptual);
//! - **alfa**: se lee y se guarda en `Color::alpha`, pero las piezas nativas son opacas;
//! - **nombres** (`green`), `color-mix()`, `light-dark()` y la sintaxis relativa: el valor
//!   CALCULADO de la página ya viene resuelto a una de las formas de arriba.
//!
//! Matrices y constantes: CSS Color 4 (§10 y el apéndice de conversiones) y OKLab (Ottosson).

/// Un color en sRGB con transferencia gamma, SIN recortar (un P3 saturado se sale de 0..1), y su
/// alfa en 0..1.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Color {
    pub r: f64,
    pub g: f64,
    pub b: f64,
    pub alpha: f64,
}

impl Color {
    /// sRGB de 8 bits por canal, recortado al gamut.
    pub fn rgb8(&self) -> (u8, u8, u8) {
        let ch = |c: f64| (c.clamp(0.0, 1.0) * 255.0).round() as u8;
        (ch(self.r), ch(self.g), ch(self.b))
    }

    /// `#rrggbb`, la forma que entienden los shells de iOS y Android.
    pub fn hex(&self) -> String {
        let (r, g, b) = self.rgb8();
        format!("#{r:02x}{g:02x}{b:02x}")
    }
}

/// Las formas aceptadas, para los mensajes de error.
pub const ACCEPTED: &str = "#rgb, #rrggbb, rgb(), hsl(), color(srgb | display-p3 …), oklch(), oklab(), lab() or lch()";

/// Lee un color CSS. `None` si no es una de las formas aceptadas.
pub fn parse(text: &str) -> Option<Color> {
    let text = text.trim();
    if let Some(hex) = text.strip_prefix('#') {
        return parse_hex(hex);
    }
    let open = text.find('(')?;
    let inner = text.strip_suffix(')')?.get(open + 1..)?;
    let name = text[..open].trim().to_ascii_lowercase();
    // `color(espacio c1 c2 c3 [/ a])`: el espacio va delante de los componentes.
    let (space, inner) = if name == "color" {
        let inner = inner.trim_start();
        let end = inner.find(|c: char| c.is_whitespace())?;
        (inner[..end].to_ascii_lowercase(), &inner[end..])
    } else {
        (String::new(), inner)
    };
    let (parts, alpha, legacy) = split_components(inner)?;
    // La forma antigua con comas solo existe en `rgb()` y `hsl()`.
    if parts.len() != 3 || (legacy && !matches!(name.as_str(), "rgb" | "rgba" | "hsl" | "hsla")) {
        return None;
    }
    let alpha = match alpha {
        Some(a) => number_or_percent(&a, 1.0)?.clamp(0.0, 1.0),
        None => 1.0,
    };
    let (r, g, b) = match name.as_str() {
        "rgb" | "rgba" => {
            let ch = |s: &str| number_or_percent(s, 255.0).map(|v| v / 255.0);
            (ch(&parts[0])?, ch(&parts[1])?, ch(&parts[2])?)
        }
        "hsl" | "hsla" => hsl_to_srgb(angle(&parts[0])?, number_or_percent(&parts[1], 100.0)? / 100.0, number_or_percent(&parts[2], 100.0)? / 100.0),
        "color" => {
            let c = [number_or_percent(&parts[0], 1.0)?, number_or_percent(&parts[1], 1.0)?, number_or_percent(&parts[2], 1.0)?];
            match space.as_str() {
                "srgb" => (c[0], c[1], c[2]),
                "srgb-linear" => encode(c),
                "display-p3" => encode(mul(&P3_TO_SRGB, c.map(decode_channel))),
                "xyz" | "xyz-d65" => encode(mul(&XYZ_TO_SRGB, c)),
                "xyz-d50" => encode(mul(&XYZ_TO_SRGB, mul(&D50_TO_D65, c))),
                _ => return None,
            }
        }
        "oklab" => oklab_to_srgb(number_or_percent(&parts[0], 1.0)?, number_or_percent(&parts[1], 0.4)?, number_or_percent(&parts[2], 0.4)?),
        "oklch" => {
            let (l, c, h) = (number_or_percent(&parts[0], 1.0)?, number_or_percent(&parts[1], 0.4)?, angle(&parts[2])?.to_radians());
            oklab_to_srgb(l, c * h.cos(), c * h.sin())
        }
        "lab" => lab_to_srgb(number_or_percent(&parts[0], 100.0)?, number_or_percent(&parts[1], 125.0)?, number_or_percent(&parts[2], 125.0)?),
        "lch" => {
            let (l, c, h) = (number_or_percent(&parts[0], 100.0)?, number_or_percent(&parts[1], 150.0)?, angle(&parts[2])?.to_radians());
            lab_to_srgb(l, c * h.cos(), c * h.sin())
        }
        _ => return None,
    };
    if !(r.is_finite() && g.is_finite() && b.is_finite()) {
        return None;
    }
    Some(Color { r, g, b, alpha })
}

/// `rgb`, `rgba`, `rrggbb` o `rrggbbaa` (sin la almohadilla).
fn parse_hex(hex: &str) -> Option<Color> {
    if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let digit = |i: usize| u8::from_str_radix(&hex[i..i + 1], 16).ok().map(|d| (d * 17) as f64 / 255.0);
    let pair = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).ok().map(|d| d as f64 / 255.0);
    match hex.len() {
        3 => Some(Color { r: digit(0)?, g: digit(1)?, b: digit(2)?, alpha: 1.0 }),
        4 => Some(Color { r: digit(0)?, g: digit(1)?, b: digit(2)?, alpha: digit(3)? }),
        6 => Some(Color { r: pair(0)?, g: pair(2)?, b: pair(4)?, alpha: 1.0 }),
        8 => Some(Color { r: pair(0)?, g: pair(2)?, b: pair(4)?, alpha: pair(6)? }),
        _ => None,
    }
}

/// Parte `a b c`, `a b c / alfa`, `a, b, c` o `a, b, c, alfa` en sus componentes y el alfa, y
/// dice si es la forma antigua con comas. Cada forma lleva exactamente lo suyo: con espacios el
/// alfa solo va tras `/` (un cuarto componente suelto no es un color), y con comas no hay `/`
/// ni componentes vacíos.
fn split_components(inner: &str) -> Option<(Vec<String>, Option<String>, bool)> {
    if inner.contains(',') {
        if inner.contains('/') {
            return None;
        }
        let mut parts: Vec<String> = inner.split(',').map(|p| p.trim().to_string()).collect();
        if parts.iter().any(|p| p.is_empty() || p.contains(char::is_whitespace)) {
            return None;
        }
        let alpha = if parts.len() == 4 { parts.pop() } else { None };
        return Some((parts, alpha, true));
    }
    let (main, alpha) = match inner.split_once('/') {
        Some((main, alpha)) => (main, Some(alpha.trim().to_string())),
        None => (inner, None),
    };
    if alpha.as_deref().is_some_and(|a| a.is_empty() || a.contains(char::is_whitespace) || a.contains('/')) {
        return None;
    }
    Some((main.split_whitespace().map(str::to_string).collect(), alpha, false))
}

/// Un número, o un porcentaje de `full` (`50%` de 255 = 127.5). `none` vale 0.
fn number_or_percent(text: &str, full: f64) -> Option<f64> {
    let text = text.trim();
    if text.eq_ignore_ascii_case("none") {
        return Some(0.0);
    }
    let value = match text.strip_suffix('%') {
        Some(p) => p.parse::<f64>().ok()? / 100.0 * full,
        None => text.parse::<f64>().ok()?,
    };
    value.is_finite().then_some(value)
}

/// Un ángulo en grados: sin unidad o `deg`, `rad`, `grad`, `turn`. `none` vale 0.
fn angle(text: &str) -> Option<f64> {
    let text = text.trim().to_ascii_lowercase();
    if text == "none" {
        return Some(0.0);
    }
    // `grad` antes que `rad`: comparten sufijo.
    let (number, scale) = if let Some(n) = text.strip_suffix("grad") {
        (n, 0.9)
    } else if let Some(n) = text.strip_suffix("rad") {
        (n, 180.0 / std::f64::consts::PI)
    } else if let Some(n) = text.strip_suffix("turn") {
        (n, 360.0)
    } else if let Some(n) = text.strip_suffix("deg") {
        (n, 1.0)
    } else {
        (text.as_str(), 1.0)
    };
    let value = number.parse::<f64>().ok()? * scale;
    value.is_finite().then_some(value)
}

/// sRGB lineal → con gamma, canal a canal (extendido: conserva el signo fuera de gamut).
fn encode_channel(c: f64) -> f64 {
    let a = c.abs();
    let v = if a <= 0.003_130_8 { 12.92 * a } else { 1.055 * a.powf(1.0 / 2.4) - 0.055 };
    v.copysign(c)
}

/// sRGB (o display-p3, misma curva) con gamma → lineal.
fn decode_channel(c: f64) -> f64 {
    let a = c.abs();
    let v = if a <= 0.040_45 { a / 12.92 } else { ((a + 0.055) / 1.055).powf(2.4) };
    v.copysign(c)
}

fn encode(linear: [f64; 3]) -> (f64, f64, f64) {
    (encode_channel(linear[0]), encode_channel(linear[1]), encode_channel(linear[2]))
}

fn mul(m: &[[f64; 3]; 3], v: [f64; 3]) -> [f64; 3] {
    [
        m[0][0] * v[0] + m[0][1] * v[1] + m[0][2] * v[2],
        m[1][0] * v[0] + m[1][1] * v[1] + m[1][2] * v[2],
        m[2][0] * v[0] + m[2][1] * v[1] + m[2][2] * v[2],
    ]
}

/// display-p3 lineal → sRGB lineal (los dos con blanco D65).
const P3_TO_SRGB: [[f64; 3]; 3] =
    [[1.224_940_176_280_56, -0.224_940_176_280_56, 0.0], [-0.042_056_954_709_688, 1.042_056_954_709_688, 0.0], [-0.019_637_554_590_334, -0.078_636_045_550_632, 1.098_273_600_140_966]];

/// XYZ (D65) → sRGB lineal.
const XYZ_TO_SRGB: [[f64; 3]; 3] = [
    [3.240_969_941_904_522_6, -1.537_383_177_570_094, -0.498_610_760_293_003_4],
    [-0.969_243_636_280_879_6, 1.875_967_501_507_720_2, 0.041_555_057_407_175_59],
    [0.055_630_079_696_993_66, -0.203_976_958_888_976_52, 1.056_971_514_242_878_6],
];

/// Adaptación cromática de Bradford, de blanco D50 a D65.
const D50_TO_D65: [[f64; 3]; 3] = [
    [0.955_473_452_704_218_2, -0.023_098_536_874_261_423, 0.063_259_308_661_021_7],
    [-0.028_369_706_963_208_136, 1.009_995_458_005_822_6, 0.021_041_398_966_943_008],
    [0.012_314_001_688_319_899, -0.020_507_696_433_477_912, 1.330_365_936_608_075_3],
];

fn oklab_to_srgb(l: f64, a: f64, b: f64) -> (f64, f64, f64) {
    let l_ = l + 0.396_337_777_4 * a + 0.215_803_757_3 * b;
    let m_ = l - 0.105_561_345_8 * a - 0.063_854_172_8 * b;
    let s_ = l - 0.089_484_177_5 * a - 1.291_485_548_0 * b;
    let (l3, m3, s3) = (l_ * l_ * l_, m_ * m_ * m_, s_ * s_ * s_);
    encode([
        4.076_741_662_1 * l3 - 3.307_711_591_3 * m3 + 0.230_969_929_2 * s3,
        -1.268_438_004_6 * l3 + 2.609_757_401_1 * m3 - 0.341_319_396_5 * s3,
        -0.004_196_086_3 * l3 - 0.703_418_614_7 * m3 + 1.707_614_701_0 * s3,
    ])
}

/// CIE Lab (blanco D50, como en CSS) → sRGB.
fn lab_to_srgb(l: f64, a: f64, b: f64) -> (f64, f64, f64) {
    const EPSILON: f64 = 216.0 / 24389.0;
    const KAPPA: f64 = 24389.0 / 27.0;
    const WHITE_D50: [f64; 3] = [0.345_7 / 0.358_5, 1.0, (1.0 - 0.345_7 - 0.358_5) / 0.358_5];
    let fy = (l + 16.0) / 116.0;
    let fx = fy + a / 500.0;
    let fz = fy - b / 200.0;
    let cube = |f: f64| if f * f * f > EPSILON { f * f * f } else { (116.0 * f - 16.0) / KAPPA };
    let y = if l > KAPPA * EPSILON { fy * fy * fy } else { l / KAPPA };
    let xyz_d50 = [cube(fx) * WHITE_D50[0], y * WHITE_D50[1], cube(fz) * WHITE_D50[2]];
    encode(mul(&XYZ_TO_SRGB, mul(&D50_TO_D65, xyz_d50)))
}

/// HSL (tono en grados, saturación y luz en 0..1) → sRGB.
fn hsl_to_srgb(h: f64, s: f64, l: f64) -> (f64, f64, f64) {
    let h = h.rem_euclid(360.0);
    let (s, l) = (s.clamp(0.0, 1.0), l.clamp(0.0, 1.0));
    let f = |n: f64| {
        let k = (n + h / 30.0).rem_euclid(12.0);
        let a = s * l.min(1.0 - l);
        l - a * (k - 3.0).min(9.0 - k).clamp(-1.0, 1.0)
    };
    (f(0.0), f(8.0), f(4.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Un componente de más, uno vacío o la forma con comas donde no existe no son colores.
    #[test]
    fn malformed_component_lists_are_rejected() {
        for bad in ["lab(50 10 10 0)", "color(srgb 1 0 0 0)", "rgb(1 2 3 4)", "rgb(1,,2,,3)", "rgb(1, 2)", "rgb(1, 2, 3 / 0.5)", "rgb(1 2 3 / )", "rgb(1 2 3 / 1 2)", "oklch(0.5, 0.1, 20)", "lab(50, 10, 10)", "rgb(1 2, 3)"] {
            assert!(parse(bad).is_none(), "{bad}");
        }
        for good in ["rgb(1 2 3)", "rgb(1 2 3 / 0.5)", "rgb(1, 2, 3)", "rgba(1, 2, 3, 0.5)", "hsla(120, 50%, 50%, 0.5)", "lab(50 10 10 / 0)", "color(srgb 1 0 0 / 0.5)"] {
            assert!(parse(good).is_some(), "{good}");
        }
    }

    fn rgb(text: &str) -> (u8, u8, u8) {
        parse(text).unwrap_or_else(|| panic!("no se leyó '{text}'")).rgb8()
    }

    /// Cada canal a menos de `tol` del esperado (las constantes publicadas van redondeadas).
    fn near(text: &str, want: (u8, u8, u8), tol: i32) {
        let got = rgb(text);
        let d = |a: u8, b: u8| (a as i32 - b as i32).abs();
        assert!(d(got.0, want.0) <= tol && d(got.1, want.1) <= tol && d(got.2, want.2) <= tol, "{text}: {got:?}, se esperaba {want:?}");
    }

    #[test]
    fn hex_forms() {
        assert_eq!(rgb("#2e7d32"), (0x2e, 0x7d, 0x32));
        assert_eq!(rgb("#2E7D32"), (0x2e, 0x7d, 0x32));
        assert_eq!(rgb("#fff"), (255, 255, 255));
        assert_eq!(rgb("#1a2"), (0x11, 0xaa, 0x22));
        let c = parse("#2e7d3280").unwrap();
        assert_eq!(c.rgb8(), (0x2e, 0x7d, 0x32));
        assert!((c.alpha - 128.0 / 255.0).abs() < 1e-9);
        assert!((parse("#f008").unwrap().alpha - 136.0 / 255.0).abs() < 1e-9);
        assert_eq!(parse("#2e7d32").unwrap().hex(), "#2e7d32");
        for bad in ["#", "#ff", "#fffff", "#ggg", "#2e7d3", "2e7d32", ""] {
            assert!(parse(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn rgb_and_hsl_functions() {
        assert_eq!(rgb("rgb(46, 125, 50)"), (46, 125, 50));
        assert_eq!(rgb("rgb(46 125 50)"), (46, 125, 50));
        assert_eq!(rgb("RGB(100% 0% 50%)"), (255, 0, 128));
        assert_eq!(rgb("rgb(300 -4 50)"), (255, 0, 50));
        let c = parse("rgba(46, 125, 50, 0.5)").unwrap();
        assert_eq!((c.rgb8(), c.alpha), ((46, 125, 50), 0.5));
        assert_eq!(parse("rgb(46 125 50 / 25%)").unwrap().alpha, 0.25);
        assert_eq!(rgb("hsl(0 100% 50%)"), (255, 0, 0));
        assert_eq!(rgb("hsl(120deg, 100%, 25%)"), (0, 128, 0));
        assert_eq!(rgb("hsl(0.5turn 100% 50%)"), (0, 255, 255));
        for bad in ["rgb(1 2)", "rgb(1 2 3 4 5)", "rgb(a b c)", "rgb(1 2 3 /)", "rgb(1 2 3", "green", "color-mix(in srgb, red, blue)"] {
            assert!(parse(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn color_function_spaces() {
        assert_eq!(rgb("color(srgb 0.2 0.5 0.2)"), (51, 128, 51));
        assert_eq!(rgb("color(srgb 20% 50% 20% / 0.4)"), (51, 128, 51));
        assert_eq!(rgb("color(srgb-linear 1 1 1)"), (255, 255, 255));
        // El rojo de P3 se sale de sRGB: se recorta al rojo de sRGB.
        assert_eq!(rgb("color(display-p3 1 0 0)"), (255, 0, 0));
        let wide = parse("color(display-p3 1 0 0)").unwrap();
        assert!(wide.r > 1.05 && wide.g < -0.1, "{wide:?}");
        // Un P3 dentro de sRGB: el gris es el mismo en los dos.
        assert_eq!(rgb("color(display-p3 0.5 0.5 0.5)"), (128, 128, 128));
        near("color(display-p3 0.2 0.5 0.2)", (0, 130, 40), 3);
        near("color(xyz-d65 0.9505 1 1.089)", (255, 255, 255), 1);
        near("color(xyz 0.4124 0.2126 0.0193)", (255, 0, 0), 1);
        near("color(xyz-d50 0.9643 1 0.8251)", (255, 255, 255), 1);
        assert!(parse("color(rec2020 1 0 0)").is_none());
        assert!(parse("color(srgb 1 0)").is_none());
    }

    #[test]
    fn ok_and_cie_spaces() {
        near("oklch(62.8% 0.2577 29.23)", (255, 0, 0), 1);
        near("oklch(0.628 0.2577 29.23deg)", (255, 0, 0), 1);
        near("oklab(1 0 0)", (255, 255, 255), 1);
        near("oklab(0 0 0)", (0, 0, 0), 0);
        near("oklab(86.64% -0.2339 0.1795)", (0, 255, 0), 1);
        near("oklch(45.2% 0.3132 264.05)", (0, 0, 255), 1);
        near("lab(54.29 80.8 69.89)", (255, 0, 0), 1);
        near("lab(100 0 0)", (255, 255, 255), 1);
        near("lch(54.29 106.84 40.85)", (255, 0, 0), 1);
        near("lab(29.57 68.3 -112.03)", (0, 0, 255), 1);
        // El del hallazgo: su verde de marca en oklch es su `#2e7d32`.
        near("oklch(52% 0.13 145)", (0x2e, 0x7d, 0x32), 3);
    }
}
