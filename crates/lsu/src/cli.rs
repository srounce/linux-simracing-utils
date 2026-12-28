//! Plain terminal frontend: coloured lines out, typed answers in.

use std::io::{self, BufRead, IsTerminal, Write};

use lsu_core::frontend::{Frontend, Level, SelectItem, SummaryRow};

const RED: &str = "\x1b[0;31m";
const GREEN: &str = "\x1b[0;32m";
const YELLOW: &str = "\x1b[1;33m";
const CYAN: &str = "\x1b[0;36m";
const MAGENTA: &str = "\x1b[0;35m";
const RESET: &str = "\x1b[0m";

pub struct Cli {
    colour: bool,
}

impl Cli {
    pub fn new() -> Self {
        Self {
            colour: io::stdout().is_terminal(),
        }
    }

    fn paint(&self, level: Level, text: &str) -> String {
        let colour = match level {
            Level::Info => CYAN,
            Level::Success => GREEN,
            Level::Warn => YELLOW,
            Level::Error => RED,
            Level::Heading => MAGENTA,
            Level::Plain => "",
        };
        if self.colour && !colour.is_empty() {
            format!("{colour}{text}{RESET}")
        } else {
            text.to_owned()
        }
    }

    /// The trimmed reply, or `None` once stdin is closed.
    fn ask(&self, prompt: &str) -> Option<String> {
        print!("{}", self.paint(Level::Info, prompt));
        let _ = io::stdout().flush();

        let mut reply = String::new();
        match io::stdin().lock().read_line(&mut reply) {
            Ok(n) if n > 0 => Some(reply.trim().to_owned()),
            _ => {
                println!();
                None
            }
        }
    }
}

impl Frontend for Cli {
    fn message(&self, level: Level, text: &str) {
        match level {
            Level::Error => eprintln!("{}", self.paint(level, text)),
            Level::Heading => println!("\n{}", self.paint(level, text)),
            _ => println!("{}", self.paint(level, text)),
        }
    }

    fn confirm(&self, question: &str, default: bool) -> bool {
        let hint = if default { "[Y/n]" } else { "[y/N]" };
        loop {
            let Some(reply) = self.ask(&format!("{question} {hint} ")) else {
                return default;
            };
            match reply.to_ascii_lowercase().as_str() {
                "" => return default,
                "y" => return true,
                "n" => return false,
                _ => println!("Please enter y or n."),
            }
        }
    }

    fn choose(&self, title: &str, options: &[String], default: usize) -> usize {
        self.message(Level::Info, title);
        for (i, option) in options.iter().enumerate() {
            println!("  {}) {option}", i + 1);
        }
        loop {
            let Some(reply) = self.ask(&format!("Choose [{}] ", default + 1)) else {
                return default;
            };
            if reply.is_empty() {
                return default;
            }
            match reply.parse::<usize>() {
                Ok(n) if (1..=options.len()).contains(&n) => return n - 1,
                _ => println!("Please enter a number from 1 to {}.", options.len()),
            }
        }
    }

    fn input(&self, prompt: &str, default: &str) -> Option<String> {
        let hint = if default.is_empty() {
            String::new()
        } else {
            format!(" [{default}]")
        };
        let reply = self.ask(&format!("{prompt}{hint}: "))?;
        Some(if reply.is_empty() {
            default.to_owned()
        } else {
            reply
        })
    }

    fn select(&self, title: &str, items: &[SelectItem], mut selected: Vec<bool>) -> Vec<bool> {
        loop {
            println!();
            self.message(Level::Info, title);
            for (i, item) in items.iter().enumerate() {
                let mark = if selected[i] { "x" } else { " " };
                println!("  {:2}) [{mark}] {:<24} {}", i + 1, item.label, item.status);
                if !item.description.is_empty() {
                    println!("           {}", item.description);
                }
            }

            let reply = self
                .ask("Numbers to toggle (e.g. 1 3), a for all, n for none, Enter to continue: ");
            match reply.as_deref() {
                None | Some("") => return selected,
                Some("a" | "A") => selected.fill(true),
                Some("n" | "N") => selected.fill(false),
                Some(reply) => {
                    for choice in reply.split([',', ' ']).filter(|c| !c.is_empty()) {
                        match choice.parse::<usize>() {
                            Ok(n) if (1..=items.len()).contains(&n) => {
                                selected[n - 1] = !selected[n - 1];
                            }
                            _ => self.message(
                                Level::Warn,
                                &format!(
                                    "Ignoring '{choice}', pick a number from 1 to {}.",
                                    items.len()
                                ),
                            ),
                        }
                    }
                }
            }
        }
    }

    fn output(&self, line: &str) {
        println!("{line}");
    }

    fn progress(&self, text: &str, current: Option<u64>, total: Option<u64>) {
        let step = match (current, total) {
            (Some(current), Some(total)) => format!("[{current}/{total}] "),
            (Some(current), None) => format!("[{current}] "),
            _ => String::new(),
        };
        self.message(Level::Info, &format!("{step}{text}"));
    }

    fn summary(&self, rows: &[SummaryRow]) {
        println!();
        self.message(Level::Info, "Summary:");
        for row in rows {
            println!("  {:<24} {}", row.name, self.paint(row.level, &row.text));
        }
    }
}
