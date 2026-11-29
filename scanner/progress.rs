use std::time::{Duration, Instant};

pub(super) struct Progress {
    started: Instant,
    first: Option<(f32, Instant)>,
    last: Option<(f32, Instant)>,
    label: String,
}

impl Progress {
    pub fn new() -> Self {
        Self {
            started: Instant::now(),
            first: None,
            last: None,
            label: String::new(),
        }
    }

    pub fn update(&mut self, status: &str) {
        let (label, counter) = status.split_once(" · ").unwrap_or((status, ""));
        let fraction = counter.split_once('/').and_then(|(done, total)| {
            let done = done.trim().parse::<f32>().ok()?;
            let total = total.trim().parse::<f32>().ok()?;
            (total > 0. && done >= 0. && done <= total).then_some(done / total)
        });
        if label != self.label
            || self
                .last
                .zip(fraction)
                .is_some_and(|((last, _), current)| current < last)
        {
            self.label = label.to_owned();
            self.first = None;
            self.last = None;
        }
        if let Some(value) = fraction {
            let now = Instant::now();
            self.first.get_or_insert((value, now));
            if self.last.is_none_or(|(last, _)| value > last) {
                self.last = Some((value, now));
            }
        }
    }

    pub fn elapsed(&self) -> String {
        clock(self.started.elapsed())
    }

    pub fn fraction(&self) -> Option<f32> {
        self.last.map(|(fraction, _)| fraction)
    }

    pub fn estimate(&self) -> Option<String> {
        let (initial, began) = self.first?;
        let (fraction, measured) = self.last?;
        let span = measured.duration_since(began).as_secs_f32();
        if span < 1. || fraction - initial < 0.005 || fraction >= 1. {
            return None;
        }
        let seconds = (span * (1. - fraction) / (fraction - initial)).clamp(1., 86_400.);
        let remaining = seconds - measured.elapsed().as_secs_f32();
        (remaining > 0.).then(|| clock(Duration::from_secs_f32(remaining)))
    }
}

fn clock(time: Duration) -> String {
    let seconds = time.as_secs();
    if seconds >= 3600 {
        format!(
            "{}:{:02}:{:02}",
            seconds / 3600,
            seconds / 60 % 60,
            seconds % 60
        )
    } else {
        format!("{}:{:02}", seconds / 60, seconds % 60)
    }
}

pub(super) fn colmap_status(line: &str) -> Option<String> {
    for (marker, label) in [
        ("Processed file [", "Поиск точек на снимках"),
        ("Matching block [", "Сопоставление ракурсов"),
        ("Processing view ", "Расчёт глубины"),
        ("Fusing image [", "Сборка облака точек"),
    ] {
        if let Some((_, count)) = line.split_once(marker) {
            let (done, total) = count.split_once('/')?;
            let done = done.trim().parse::<u32>().ok()?;
            let total = total
                .trim_start()
                .split(|c: char| !c.is_ascii_digit())
                .next()?
                .parse::<u32>()
                .ok()?;
            return (done <= total && total > 0).then(|| format!("{label} · {done}/{total}"));
        }
    }
    if let Some((left, _)) = line.split_once("% complete (") {
        let done = left.split_whitespace().last()?.parse::<u32>().ok()?;
        return (done <= 100).then(|| format!("Оптимизация сетки · {done}/100"));
    }
    for (marker, label) in [
        ("=== Feature matching ===", "Сопоставление ракурсов"),
        (
            "=== Sparse reconstruction ===",
            "Восстановление положения камер",
        ),
        (
            "=== Dense reconstruction ===",
            "Подготовка плотной реконструкции",
        ),
        ("Writing output:", "Запись реконструкции"),
    ] {
        if line.contains(marker) {
            return Some(label.to_owned());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_colmap_measurable_stages() {
        assert_eq!(
            colmap_status("patch_match.cc:419] === Processing view 16 / 46 for file.jpg ===")
                .as_deref(),
            Some("Расчёт глубины · 16/46")
        );
        assert_eq!(
            colmap_status("mesh_simplification.cc:543]   80% complete (37 faces remaining)")
                .as_deref(),
            Some("Оптимизация сетки · 80/100")
        );
        assert!(colmap_status("Initialization: 0.32s").is_none());
    }
}
