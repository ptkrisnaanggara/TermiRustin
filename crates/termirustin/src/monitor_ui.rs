//! Live server dashboard: CPU, memory, swap, disk, load and network.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Result;
use crossterm::event::{self, Event, KeyCode, KeyEventKind};
use ratatui::DefaultTerminal;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Gauge, Paragraph, Sparkline};
use termirustin_core::SshSession;
use termirustin_core::alerts::{Alert, Watch};
use termirustin_core::monitor::{self, Metrics, human_bytes, human_duration};
use termirustin_core::traffic;
use tokio::sync::mpsc;

const HISTORY: usize = 120;

enum Update {
    Metrics(Metrics),
    Quota(Result<traffic::QuotaStatus, String>),
    Error(String),
}

/// Show the dashboard until the user presses q or Esc.
pub async fn run(
    terminal: &mut DefaultTerminal,
    session: Arc<SshSession>,
    title: &str,
    interval: Duration,
    conn: &termirustin_core::Connection,
) -> Result<()> {
    let quota = conn.traffic_quota.clone();
    let mut watch = Watch::default();
    let mut warnings: Vec<Alert> = Vec::new();
    let (tx, mut rx) = mpsc::channel(8);
    let sampler = tokio::spawn(async move {
        let mut prev: Option<(monitor::Snapshot, Instant)> = None;
        let mut last_quota: Option<Instant> = None;
        loop {
            if let Some(cfg) = &quota
                && last_quota.is_none_or(|t| t.elapsed() > Duration::from_secs(60))
            {
                last_quota = Some(Instant::now());
                let st = crate::quota_status(&session, cfg)
                    .await
                    .map_err(|e| format!("{e:#}"));
                if tx.send(Update::Quota(st)).await.is_err() {
                    break;
                }
            }
            let update = match monitor::sample(&session).await {
                Ok(snap) => {
                    let now = Instant::now();
                    let m = match &prev {
                        Some((p, t)) => {
                            Metrics::between(Some(p), &snap, now.duration_since(*t).as_secs_f64())
                        }
                        None => Metrics::between(None, &snap, 0.0),
                    };
                    prev = Some((snap, now));
                    Update::Metrics(m)
                }
                Err(e) => Update::Error(format!("{e:#}")),
            };
            if tx.send(update).await.is_err() {
                break;
            }
            tokio::time::sleep(interval).await;
        }
    });

    let mut latest: Option<Metrics> = None;
    let mut quota_state: Option<Result<traffic::QuotaStatus, String>> = None;
    let mut error: Option<String> = None;
    let mut cpu_hist: VecDeque<u64> = VecDeque::with_capacity(HISTORY);
    let mut rx_hist: VecDeque<u64> = VecDeque::with_capacity(HISTORY);
    let mut tx_hist: VecDeque<u64> = VecDeque::with_capacity(HISTORY);

    let result = loop {
        while let Ok(u) = rx.try_recv() {
            match u {
                Update::Metrics(m) => {
                    push(&mut cpu_hist, m.cpu_percent.round() as u64);
                    push(&mut rx_hist, m.rx_bytes_per_sec as u64);
                    push(&mut tx_hist, m.tx_bytes_per_sec as u64);
                    if let Some(limits) = &conn.alerts {
                        for a in watch.check(limits, &m) {
                            warnings.retain(|w| w.what != a.what);
                            if a.raised {
                                crate::tui::bell();
                                warnings.push(a);
                            }
                        }
                    }
                    latest = Some(m);
                    error = None;
                }
                Update::Quota(q) => quota_state = Some(q),
                Update::Error(e) => error = Some(e),
            }
        }
        if let Err(e) = terminal.draw(|f| {
            draw(
                f,
                title,
                latest.as_ref(),
                error.as_deref(),
                &warnings,
                &cpu_hist,
                &rx_hist,
                &tx_hist,
                quota_state.as_ref(),
            )
        }) {
            break Err(e.into());
        }
        if event::poll(Duration::from_millis(150))?
            && let Event::Key(k) = event::read()?
            && k.kind == KeyEventKind::Press
            && matches!(k.code, KeyCode::Char('q') | KeyCode::Esc)
        {
            break Ok(());
        }
    };
    sampler.abort();
    result
}

fn push(h: &mut VecDeque<u64>, v: u64) {
    if h.len() == HISTORY {
        h.pop_front();
    }
    h.push_back(v);
}

fn level_color(p: f64) -> Color {
    if p >= 90.0 {
        Color::Red
    } else if p >= 70.0 {
        Color::Yellow
    } else {
        Color::Green
    }
}

fn gauge<'a>(title: &'a str, pct: f64, label: String) -> Gauge<'a> {
    Gauge::default()
        .block(Block::default().borders(Borders::ALL).title(title))
        .gauge_style(Style::default().fg(level_color(pct)))
        .ratio((pct / 100.0).clamp(0.0, 1.0))
        .label(label)
}

#[allow(clippy::too_many_arguments)]
fn draw(
    f: &mut ratatui::Frame,
    title: &str,
    m: Option<&Metrics>,
    error: Option<&str>,
    warnings: &[Alert],
    cpu: &VecDeque<u64>,
    rx: &VecDeque<u64>,
    tx: &VecDeque<u64>,
    quota: Option<&Result<traffic::QuotaStatus, String>>,
) {
    let area = f.area();
    let disks: &[monitor::Disk] = m.map_or(&[], |m| &m.disks);
    let mut other: Vec<&monitor::Disk> = disks.iter().filter(|d| d.mount != "/").collect();
    let disk_rows = other.len().min(6) as u16;
    let [header, gauges, disk_area, quota_area, charts, footer] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(6),
        Constraint::Length(if disk_rows > 0 { disk_rows + 2 } else { 0 }),
        Constraint::Length(if quota.is_some() { 3 } else { 0 }),
        Constraint::Min(6),
        Constraint::Length(1),
    ])
    .areas(area);

    let head = match m {
        Some(m) => format!(
            " {title} — {}{}  ·  {} CPUs  ·  load {:.2} {:.2} {:.2}  ·  up {}",
            m.hostname,
            if m.in_container { " [container]" } else { "" },
            m.cpus,
            m.load[0],
            m.load[1],
            m.load[2],
            human_duration(m.uptime_secs)
        ),
        None => format!(" {title} — collecting…"),
    };
    f.render_widget(
        Paragraph::new(head).style(
            Style::default()
                .add_modifier(Modifier::BOLD)
                .fg(Color::Cyan),
        ),
        header,
    );

    let Some(m) = m else {
        if let Some(e) = error {
            f.render_widget(Paragraph::new(e.to_string()).red(), gauges);
        }
        return;
    };

    let [g1, g2] = Layout::vertical([Constraint::Length(3), Constraint::Length(3)]).areas(gauges);
    let [cpu_a, mem_a] =
        Layout::horizontal([Constraint::Percentage(50), Constraint::Percentage(50)]).areas(g1);
    let [swap_a, disk_a] =
        Layout::horizontal([Constraint::Percentage(50), Constraint::Percentage(50)]).areas(g2);
    f.render_widget(
        gauge("CPU", m.cpu_percent, format!("{:.1}%", m.cpu_percent)),
        cpu_a,
    );
    f.render_widget(
        gauge(
            "Memory",
            m.mem_percent,
            format!(
                "{} / {} ({:.0}%)",
                human_bytes(m.mem_used_kb as f64 * 1024.0),
                human_bytes(m.mem_total_kb as f64 * 1024.0),
                m.mem_percent
            ),
        ),
        mem_a,
    );
    f.render_widget(
        gauge("Swap", m.swap_percent, format!("{:.0}%", m.swap_percent)),
        swap_a,
    );
    f.render_widget(
        gauge(
            "Disk /",
            m.disk_percent,
            format!(
                "{} / {} ({:.0}%)",
                human_bytes(m.disk_used_kb as f64 * 1024.0),
                human_bytes(m.disk_total_kb as f64 * 1024.0),
                m.disk_percent
            ),
        ),
        disk_a,
    );

    if disk_rows > 0 {
        // The fullest ones when there are too many to show.
        other.sort_by(|a, b| b.percent.total_cmp(&a.percent));
        let lines: Vec<Line> = other
            .iter()
            .take(disk_rows as usize)
            .map(|d| {
                Line::from(vec![
                    Span::styled(
                        format!(" {:>3.0}%  ", d.percent),
                        Style::default().fg(level_color(d.percent)),
                    ),
                    Span::raw(format!(
                        "{}  {} / {}",
                        d.mount,
                        human_bytes(d.used_kb as f64 * 1024.0),
                        human_bytes(d.total_kb as f64 * 1024.0)
                    )),
                ])
            })
            .collect();
        f.render_widget(
            Paragraph::new(lines).block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(format!("Other disks ({})", other.len())),
            ),
            disk_area,
        );
    }

    match quota {
        Some(Ok(q)) => {
            let gb = |b: u64| b as f64 / 1e9;
            let warn = if q.projected_bytes > q.limit_bytes {
                "  ⚠ on track to exceed"
            } else {
                ""
            };
            f.render_widget(
                gauge(
                    "Traffic quota",
                    q.percent,
                    format!(
                        "{:.1} / {:.0} GB ({:.0}%)  ·  resets {}  ·  projected {:.0} GB{warn}",
                        gb(q.used_bytes),
                        gb(q.limit_bytes),
                        q.percent,
                        q.next_reset,
                        gb(q.projected_bytes)
                    ),
                ),
                quota_area,
            );
        }
        Some(Err(e)) => f.render_widget(
            Paragraph::new(e.clone())
                .block(
                    Block::default()
                        .borders(Borders::ALL)
                        .title("Traffic quota"),
                )
                .yellow(),
            quota_area,
        ),
        None => {}
    }

    let [cpu_chart, net_chart] =
        Layout::vertical([Constraint::Percentage(50), Constraint::Percentage(50)]).areas(charts);
    sparkline(f, cpu_chart, "CPU % history", cpu, Color::Green, Some(100));
    let [rx_a, tx_a] = Layout::horizontal([Constraint::Percentage(50), Constraint::Percentage(50)])
        .areas(net_chart);
    sparkline(
        f,
        rx_a,
        &format!(
            "↓ RX {}/s  (total {})",
            human_bytes(m.rx_bytes_per_sec),
            human_bytes(m.rx_total as f64)
        ),
        rx,
        Color::Blue,
        None,
    );
    sparkline(
        f,
        tx_a,
        &format!(
            "↑ TX {}/s  (total {})",
            human_bytes(m.tx_bytes_per_sec),
            human_bytes(m.tx_total as f64)
        ),
        tx,
        Color::Magenta,
        None,
    );

    let mut spans = vec![Span::raw(" q/Esc back")];
    for w in warnings {
        spans.push(Span::styled(
            format!("  ⚠ {w}"),
            Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
        ));
    }
    if let Some(e) = error {
        spans.push(Span::styled(
            format!("  ·  last sample failed: {e}"),
            Style::default().fg(Color::Red),
        ));
    }
    f.render_widget(Paragraph::new(Line::from(spans)).dim(), footer);
}

fn sparkline(
    f: &mut ratatui::Frame,
    area: Rect,
    title: &str,
    data: &VecDeque<u64>,
    color: Color,
    max: Option<u64>,
) {
    // Show the most recent samples that fit the width.
    let width = area.width.saturating_sub(2) as usize;
    let skip = data.len().saturating_sub(width);
    let values: Vec<u64> = data.iter().skip(skip).copied().collect();
    let mut s = Sparkline::default()
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(title.to_string()),
        )
        .data(&values)
        .style(Style::default().fg(color));
    if let Some(max) = max {
        s = s.max(max);
    }
    f.render_widget(s, area);
}
