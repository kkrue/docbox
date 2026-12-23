//! First start: pick the AI that files documents, and check that it works.
//! Also the pieces that Settings shares: the choices, and what each one means
//! for privacy.

use crate::config::Config;
use eframe::egui::{self, RichText, Vec2};
use std::collections::HashMap;

/// (setting, name, where the documents' text goes)
pub const CHOICES: [(&str, &str, &str); 5] = [
    ("ollama", "Ollama on this computer", "Free and private: your documents never leave this computer. Needs Ollama (ollama.com) and a model."),
    ("gemini", "Google Gemini", "Needs an API key. The text of every document you add is sent to Google."),
    ("claude", "Anthropic Claude", "Needs an API key. The text of every document you add is sent to Anthropic."),
    ("openai", "OpenAI ChatGPT", "Needs an API key. The text of every document you add is sent to OpenAI."),
    ("local", "Local server (LM Studio, llama.cpp…)", "Private if the server is yours. The text of every document you add is sent to that address."),
];

pub fn about(provider: &str) -> &'static str {
    CHOICES.iter().find(|c| c.0 == provider).map(|c| c.2).unwrap_or("")
}

pub enum Click {
    None,
    Check,
    ChooseLibrary,
    Later,
}

/// The window's contents. The caller does the checking and saving.
pub fn show(ctx: &egui::Context, cfg: &mut Config, keys: &mut HashMap<&'static str, String>, show_key: &mut bool, busy: bool, error: Option<&str>) -> Click {
    let mut click = Click::None;
    egui::Window::new("Welcome to DocBox").id(egui::Id::new("setup")).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO).order(egui::Order::Foreground).show(ctx, |ui| {
        ui.set_width(600.0);
        ui.label("DocBox uses an AI to read your documents and file them. Which one should it use?");
        ui.add_space(6.0);
        for (k, name, what) in CHOICES {
            ui.radio_value(&mut cfg.ai_provider, k.to_string(), RichText::new(name).size(15.0));
            if cfg.ai_provider == k {
                ui.indent(k, |ui| {
                    crate::look::soft(ui, what);
                    match k {
                        "ollama" => {
                            ui.horizontal(|ui| {
                                ui.label("Address");
                                ui.add(egui::TextEdit::singleline(&mut cfg.ollama_url).desired_width(300.0));
                            });
                        }
                        _ => {
                            if k == "local" {
                                ui.horizontal(|ui| {
                                    ui.label("Address");
                                    ui.add(egui::TextEdit::singleline(&mut cfg.local_url).desired_width(300.0));
                                });
                            }
                            ui.horizontal(|ui| {
                                ui.label(if k == "local" { "API key (if it needs one)" } else { "API key" });
                                ui.add(egui::TextEdit::singleline(keys.entry(k).or_default()).password(!*show_key).desired_width(300.0));
                                if ui.button(if *show_key { "Hide" } else { "Show" }).clicked() {
                                    *show_key = !*show_key;
                                }
                            });
                        }
                    }
                });
            }
        }
        ui.add_space(8.0);
        ui.separator();
        ui.horizontal(|ui| {
            ui.label("Keep documents in");
            ui.add(egui::TextEdit::singleline(&mut cfg.library_dir).desired_width(370.0));
            if ui.button("Choose…").clicked() {
                click = Click::ChooseLibrary;
            }
        });
        if let Some(e) = error {
            ui.add_space(4.0);
            ui.add(egui::Label::new(RichText::new(e).color(crate::look::ORANGE)).wrap());
        }
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if busy {
                ui.spinner();
                ui.label("Checking the AI…");
            } else {
                if ui.add(egui::Button::new(RichText::new("Start").strong()).min_size(Vec2::new(100.0, 30.0))).clicked() {
                    click = Click::Check;
                }
                if ui.button("Not Now").on_hover_text("Anything you add waits until an AI is set up").clicked() {
                    click = Click::Later;
                }
            }
        });
        ui.add_space(2.0);
    });
    click
}
