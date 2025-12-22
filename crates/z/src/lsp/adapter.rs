use std::ops::Range;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Result;
use collections::HashSet;
use editor::{CompletionProvider, GotoDefinitionKind, SemanticsProvider};
use gpui::{App, AppContext as _, Context, Entity, Task, Window};
use language::{Anchor, Buffer, BufferRow, ToPoint as _};
use lsp::LanguageServerId;
use multi_buffer::ExcerptId;
use project::{
    lsp_store::CacheInlayHints, Completion, CompletionDisplayOptions, CompletionResponse,
    CompletionSource, DocumentHighlight, Hover, HoverBlock, HoverBlockKind, InlayHint,
    InvalidationStrategy, LocationLink, ProjectTransaction,
};
use text::Point;

use super::{LspClient, LspHoverContent, LspPosition};

pub struct LspClientAdapter {
    client: Arc<dyn LspClient>,
    file_path: PathBuf,
    server_id: LanguageServerId,
}

impl LspClientAdapter {
    pub fn new(client: Arc<dyn LspClient>, file_path: PathBuf) -> Self {
        Self {
            client,
            file_path,
            server_id: LanguageServerId(0),
        }
    }

    fn anchor_to_position(&self, anchor: Anchor, buffer: &Buffer) -> LspPosition {
        let point = anchor.to_point(buffer);
        LspPosition {
            line: point.row,
            character: point.column,
        }
    }
}

impl CompletionProvider for LspClientAdapter {
    fn completions(
        &self,
        _excerpt_id: ExcerptId,
        buffer: &Entity<Buffer>,
        buffer_position: Anchor,
        trigger: lsp::CompletionContext,
        _window: &mut Window,
        cx: &mut Context<editor::Editor>,
    ) -> Task<Result<Vec<CompletionResponse>>> {
        let buffer_snapshot = buffer.read(cx);
        let position = self.anchor_to_position(buffer_position, buffer_snapshot);

        let trigger = if trigger.trigger_kind == lsp::CompletionTriggerKind::TRIGGER_CHARACTER {
            trigger
                .trigger_character
                .and_then(|s| s.chars().next())
                .map(super::CompletionTrigger::Character)
        } else {
            Some(super::CompletionTrigger::Invoked)
        };

        let client = self.client.clone();
        let file_path = self.file_path.clone();
        let server_id = self.server_id;
        let buffer = buffer.clone();

        cx.spawn(async move |_, cx| {
            let completions = client.completions(&file_path, position, trigger).await?;

            let zed_completions: Vec<Completion> = completions
                .into_iter()
                .filter_map(|c| {
                    let (_offset, anchor) = cx
                        .read_entity(&buffer, |buffer, _| {
                            let point = Point::new(position.line, position.character);
                            let offset = buffer.point_to_offset(point);
                            let anchor = buffer.anchor_before(offset);
                            (offset, anchor)
                        })
                        .ok()?;

                    let new_text = c.insert_text.clone().unwrap_or_else(|| c.label.clone());

                    let label = language::CodeLabel {
                        text: c.label.clone(),
                        runs: vec![],
                        filter_range: 0..c.label.len(),
                    };

                    Some(Completion {
                        replace_range: anchor..anchor,
                        new_text,
                        label,
                        documentation: None,
                        source: CompletionSource::Lsp {
                            insert_range: None,
                            server_id,
                            lsp_completion: Box::new(c.lsp_completion),
                            lsp_defaults: None,
                            resolved: false,
                        },
                        icon_path: None,
                        match_start: None,
                        snippet_deduplication_key: None,
                        insert_text_mode: None,
                        confirm: None,
                    })
                })
                .collect();

            Ok(vec![CompletionResponse {
                completions: zed_completions,
                display_options: CompletionDisplayOptions::default(),
                is_incomplete: false,
            }])
        })
    }

    fn is_completion_trigger(
        &self,
        buffer: &Entity<Buffer>,
        _position: Anchor,
        text: &str,
        _trigger_in_words: bool,
        cx: &mut Context<editor::Editor>,
    ) -> bool {
        let buffer = buffer.read(cx);
        if let Some(language) = buffer.language()
            && let Some(pair) = language.config().brackets.pairs.first()
            && text == pair.start.as_str()
        {
            return true;
        }
        matches!(
            text,
            "." | ":" | "<" | "\"" | "/" | "(" | "{" | "[" | "'" | "`" | "@" | "#"
        )
    }

    fn show_snippets(&self) -> bool {
        true
    }
}

impl SemanticsProvider for LspClientAdapter {
    fn hover(
        &self,
        buffer: &Entity<Buffer>,
        position: Anchor,
        cx: &mut App,
    ) -> Option<Task<Option<Vec<Hover>>>> {
        let buffer_snapshot = buffer.read(cx);
        let pos = self.anchor_to_position(position, buffer_snapshot);
        let client = self.client.clone();
        let file_path = self.file_path.clone();

        Some(cx.background_spawn(async move {
            match client.hover(&file_path, pos).await {
                Ok(Some(hover)) => {
                    let contents: Vec<HoverBlock> = hover
                        .contents
                        .into_iter()
                        .map(|content| match content {
                            LspHoverContent::Text(text) => HoverBlock {
                                text,
                                kind: HoverBlockKind::PlainText,
                            },
                            LspHoverContent::Markdown(text) => HoverBlock {
                                text,
                                kind: HoverBlockKind::Markdown,
                            },
                            LspHoverContent::Code { language, value } => HoverBlock {
                                text: value,
                                kind: HoverBlockKind::Code { language },
                            },
                        })
                        .collect();

                    if contents.is_empty() {
                        None
                    } else {
                        Some(vec![Hover {
                            contents,
                            range: None,
                            language: None,
                        }])
                    }
                }
                Ok(None) => None,
                Err(e) => {
                    log::error!("Hover failed: {}", e);
                    None
                }
            }
        }))
    }

    fn definitions(
        &self,
        buffer: &Entity<Buffer>,
        position: Anchor,
        _kind: GotoDefinitionKind,
        cx: &mut App,
    ) -> Option<Task<Result<Option<Vec<LocationLink>>>>> {
        let buffer_snapshot = buffer.read(cx);
        let pos = self.anchor_to_position(position, buffer_snapshot);
        let client = self.client.clone();
        let file_path = self.file_path.clone();

        Some(cx.background_spawn(async move {
            let locations = client.goto_definition(&file_path, pos).await?;
            if locations.is_empty() {
                Ok(None)
            } else {
                Ok(Some(vec![]))
            }
        }))
    }

    fn document_highlights(
        &self,
        buffer: &Entity<Buffer>,
        position: Anchor,
        cx: &mut App,
    ) -> Option<Task<Result<Vec<DocumentHighlight>>>> {
        let buffer_snapshot = buffer.read(cx);
        let pos = self.anchor_to_position(position, buffer_snapshot);
        let client = self.client.clone();
        let file_path = self.file_path.clone();

        Some(cx.background_spawn(async move {
            let _highlights = client.document_highlights(&file_path, pos).await?;
            Ok(vec![])
        }))
    }

    fn inline_values(
        &self,
        _buffer_handle: Entity<Buffer>,
        _range: Range<Anchor>,
        _cx: &mut App,
    ) -> Option<Task<Result<Vec<InlayHint>>>> {
        None
    }

    fn applicable_inlay_chunks(
        &self,
        _buffer: &Entity<Buffer>,
        _ranges: &[Range<Anchor>],
        _cx: &mut App,
    ) -> Vec<Range<BufferRow>> {
        vec![]
    }

    fn invalidate_inlay_hints(&self, _for_buffers: &HashSet<language::BufferId>, _cx: &mut App) {}

    fn inlay_hints(
        &self,
        _invalidate: InvalidationStrategy,
        _buffer: Entity<Buffer>,
        _ranges: Vec<Range<Anchor>>,
        _known_chunks: Option<(clock::Global, HashSet<Range<BufferRow>>)>,
        _cx: &mut App,
    ) -> Option<collections::HashMap<Range<BufferRow>, Task<Result<CacheInlayHints>>>> {
        None
    }

    fn supports_inlay_hints(&self, _buffer: &Entity<Buffer>, _cx: &mut App) -> bool {
        false
    }

    fn range_for_rename(
        &self,
        _buffer: &Entity<Buffer>,
        _position: Anchor,
        _cx: &mut App,
    ) -> Option<Task<Result<Option<Range<Anchor>>>>> {
        None
    }

    fn perform_rename(
        &self,
        _buffer: &Entity<Buffer>,
        _position: Anchor,
        _new_name: String,
        _cx: &mut App,
    ) -> Option<Task<Result<ProjectTransaction>>> {
        None
    }
}
