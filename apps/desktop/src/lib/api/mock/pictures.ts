/** Something to look at and listen to for the preview, made on the spot. */
import { hash, random } from "./entries";

const TIMES = [
  { sky: ["#f7d9b5", "#e88f6d"], sun: "#fff3d6", sea: "#3d6480", far: "#7a6f86", near: "#2d3b4a" },
  { sky: ["#dcecf5", "#8fbfdd"], sun: "#ffffff", sea: "#2f7f98", far: "#7fa3a8", near: "#39604f" },
  { sky: ["#f3e7cf", "#a9cbd0"], sun: "#fffbe9", sea: "#4b8f97", far: "#95a99b", near: "#55704a" },
  { sky: ["#5a5f8c", "#1f2a4d"], sun: "#f6e7c4", sea: "#1b3354", far: "#343c63", near: "#141b30" },
];

/** A landscape with sea, always the same for the same name. */
export function picture(name: string): string {
  const next = random(hash(name) || 1);
  const { sky, sun, sea, far, near } = TIMES[Math.floor(next() * TIMES.length)]!;
  const upright = next() < 0.25;
  const wide = /panorama|파노라마/i.test(name);
  const [width, height] = wide ? [2400, 720] : upright ? [900, 1200] : [1200, 900];
  const horizon = height * (0.5 + next() * 0.16);
  const ridge = (base: number, rise: number, steps: number) => {
    const points = Array.from({ length: steps + 1 }, (_, i) => {
      const x = (width / steps) * i;
      return `${Math.round(x)},${Math.round(base - rise * Math.sin((i / steps) * Math.PI) - next() * rise * 0.5)}`;
    });
    return `M0,${height}L${points.join("L")}L${width},${height}Z`;
  };
  const waves = Array.from({ length: 9 }, () => {
    const y = horizon + 20 + next() * (height - horizon) * 0.5;
    const length = 40 + next() * 200;
    return `<rect x="${next() * width}" y="${y}" width="${length}" height="3" fill="#fff" opacity=".25"/>`;
  }).join("");
  const svg =
    `<svg xmlns="http://www.w3.org/2000/svg" width="${width}" height="${height}" viewBox="0 0 ${width} ${height}">` +
    `<defs><linearGradient id="s" x1="0" y1="1" x2="0" y2="0"><stop stop-color="${sky[0]}"/><stop offset="1" stop-color="${sky[1]}"/></linearGradient></defs>` +
    `<rect width="${width}" height="${height}" fill="url(#s)"/>` +
    `<circle cx="${width * (0.2 + next() * 0.6)}" cy="${horizon * (0.4 + next() * 0.4)}" r="${46 + next() * 24}" fill="${sun}"/>` +
    `<path d="${ridge(horizon, height * 0.18, 14)}" fill="${far}"/>` +
    `<rect y="${horizon}" width="${width}" height="${height - horizon}" fill="${sea}"/>${waves}` +
    `<path d="${ridge(height * 0.95, height * 0.12, 9)}" fill="${near}"/></svg>`;
  return `data:image/svg+xml,${encodeURIComponent(svg)}`;
}

/** Two seconds of a chord as a WAV file. */
export function sound(name: string): string {
  const rate = 8000;
  const samples = rate * 2;
  const bytes = new Uint8Array(44 + samples);
  const view = new DataView(bytes.buffer);
  const text = (at: number, value: string) =>
    [...value].forEach((c, i) => (bytes[at + i] = c.charCodeAt(0)));
  text(0, "RIFF");
  view.setUint32(4, 36 + samples, true);
  text(8, "WAVEfmt ");
  view.setUint32(16, 16, true);
  view.setUint16(20, 1, true);
  view.setUint16(22, 1, true);
  view.setUint32(24, rate, true);
  view.setUint32(28, rate, true);
  view.setUint16(32, 1, true);
  view.setUint16(34, 8, true);
  text(36, "data");
  view.setUint32(40, samples, true);
  const root = 196 + (hash(name) % 5) * 22;
  for (let i = 0; i < samples; i++) {
    const at = i / rate;
    const wave = [1, 1.25, 1.5].reduce(
      (sum, ratio) => sum + Math.sin(at * root * ratio * 2 * Math.PI),
      0,
    );
    bytes[44 + i] = 128 + Math.round(wave * 24 * Math.exp(-at * 1.6));
  }
  return URL.createObjectURL(new Blob([bytes], { type: "audio/wav" }));
}

const SAMPLES: Record<string, string> = {
  rs: `//! Layers are composited from back to front.

use crate::{render::Pass, text::Cluster};

/// A surface with its own opacity and transform.
#[derive(Debug, Clone, Default)]
pub struct Layer {
    pub children: Vec<Layer>,
    pub opacity: f32,
    dirty: bool,
}

impl Layer {
    /// Marks this layer and everything above it.
    pub fn invalidate(&mut self) {
        self.dirty = true;
        for child in &mut self.children {
            child.invalidate();
        }
    }

    pub fn draw(&self, pass: &mut Pass<'_>) {
        if self.opacity <= f32::EPSILON {
            return;
        }
        pass.push(self.opacity);
        self.children.iter().for_each(|c| c.draw(pass));
        pass.pop();
    }
}
`,
  toml: `[package]
name = "paperboat"
version = "3.8.1"
edition = "2024"
license = "MIT"

[features]
default = ["vulkan", "text"]
vulkan = []
text = ["dep:shaper"]
`,
  json: `{
  "case": "wraps at the last space",
  "width": 320,
  "input": "Boats made of paper do not sink at once.",
  "lines": [
    { "text": "Boats made of paper", "width": 301.5 },
    { "text": "do not sink at once.", "width": 288 }
  ]
}
`,
  csv: `time,temperature,humidity,wind
00:00,14.2,71,2.1
00:10,14.1,71,2.4
00:20,14.0,72,2.2
00:30,13.8,73,1.9
00:40,13.8,73,1.7
00:50,13.7,74,1.8
`,
};

const NOTES = {
  en: `Passports, boarding passes
Rain jacket, there is always wind
Hiking boots for Hallasan
Sun cream, hat
Charger, power bank
Cash for the tangerine stands
`,
  ko: `신분증, 탑승권
바람막이 (제주는 늘 바람)
한라산 갈 등산화
선크림, 모자
충전기, 보조 배터리
귤 살 현금
`,
};

export function sample(name: string, language: string): string {
  const extension = name.slice(name.lastIndexOf(".") + 1).toLowerCase();
  return SAMPLES[extension] ?? (language === "ko" ? NOTES.ko : NOTES.en);
}
