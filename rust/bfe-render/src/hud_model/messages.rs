//! Classic kill notices and chat share the headset's upper-left column.
//! Use the published UTF-16 slices directly, including localized names.
use super::*;

fn split(font: &Font, text: &[u16], width: f64) -> usize {
    let mut advance = 0.;
    let mut space = 0;
    let mut breaks = [false; 512];
    bfe_text::breaks(text, &mut breaks);
    let mut reader = font.reader(text);
    for (i, ch) in text.iter().enumerate() {
        if *ch == u16::from(b' ') || breaks.get(i) == Some(&true) {
            space = i;
        }
        advance += reader.step(i, 1., 1.);
        if advance > width {
            return if space > 0 { space } else { i.max(1) };
        }
    }
    text.len()
}

impl HudModel {
    pub(super) fn visor_messages(&mut self) {
        if self.message_count == 0 {
            return;
        }
        let font = &self.fonts[0];
        let step = font.height.max(20.);
        let panel = MessagePanel::new(step, f64::INFINITY);
        let mut rows: [(&[u16], Color); MessagePanel::ROWS] = [(&[], [0.; 4]); MessagePanel::ROWS];
        let mut count = 0;
        for msg in &self.messages[..self.message_count] {
            let mut text = if msg.text == 0 {
                &msg.line[..msg.len]
            } else {
                self.texts.get(msg.text).map_or(&[][..], Vec::as_slice)
            };
            let color = MessagePanel::ink(alpha(msg.color, ((10. - msg.age) / 0.5).clamp(0., 1.)));
            while !text.is_empty() {
                let end = split(font, text, panel.width);
                let (row, rest) = text.split_at(end);
                if color[3] > 0. && font.width(row, 1., 1.) > 0. {
                    if count == rows.len() {
                        // A long chat message can outlive the earlier kills.
                        rows.rotate_left(1);
                        count -= 1;
                    }
                    rows[count] = (row, color);
                    count += 1;
                }
                text = rest;
                while text.first() == Some(&u16::from(b' ')) {
                    text = &text[1..];
                }
            }
        }
        let at = self.at(0., 0., true);
        let solid = self.texture(SOLID);
        let rows = &rows[..count];
        let budget: usize = rows.iter().map(|(text, _)| text.len()).sum();
        if self.batch.count + budget < QUADS {
            let strength = rows.iter().map(|(_, c)| c[3]).fold(0., f64::max);
            panel.draw(&mut self.batch, at, solid, [0.; 2], count as f64, strength);
        }
        for (i, &(text, ink)) in rows.iter().enumerate() {
            font.draw(
                &mut self.batch,
                at,
                0.,
                i as f64 * step,
                text,
                ink,
                0,
                1.,
                1.,
                0.,
            );
        }
    }
}
