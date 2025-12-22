use std::cell::RefCell;
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::str::FromStr;
use std::sync::Arc;

use anyhow::Result;
use collections::HashSet;
use editor::{CompletionProvider, GotoDefinitionKind, SemanticsProvider};
use gpui::{App, AppContext as _, Context, Entity, Task, Window};
use language::{
    point_from_lsp, point_to_lsp, Anchor, Buffer, BufferRow, PointUtf16, ToOffset, ToPointUtf16 as _,
};
use lsp::LanguageServer;
use lsp::LanguageServerId;
use multi_buffer::ExcerptId;
use project::{
    lsp_store::CacheInlayHints, Completion, CompletionDisplayOptions, CompletionResponse,
    CompletionSource, DocumentHighlight, Hover, HoverBlock, HoverBlockKind, InlayHint,
    InvalidationStrategy, LocationLink, ProjectTransaction,
};

pub struct LspAdapter {
    server: Arc<LanguageServer>,
    #[allow(dead_code)]
    file_path: PathBuf,
    file_uri: lsp::Uri,
}

impl LspAdapter {
    pub fn new(server: Arc<LanguageServer>, file_path: PathBuf) -> Self {
        let file_uri = lsp::Uri::from_file_path(&file_path)
            .unwrap_or_else(|_| lsp::Uri::from_str("file:///unknown").expect("valid uri"));
        Self {
            server,
            file_path,
            file_uri,
        }
    }

    fn server_id(&self) -> LanguageServerId {
        self.server.server_id()
    }

    fn anchor_to_lsp_position(&self, anchor: Anchor, buffer: &Buffer) -> lsp::Position {
        let point_utf16 = anchor.to_point_utf16(buffer);
        point_to_lsp(point_utf16)
    }

    #[allow(dead_code)]
    fn lsp_position_to_anchor(&self, position: lsp::Position, buffer: &Buffer) -> Anchor {
        let unclipped = point_from_lsp(position);
        let point = PointUtf16::new(
            unclipped.0.row.min(buffer.max_point_utf16().row),
            unclipped.0.column,
        );
        let offset = buffer.point_utf16_to_offset(point);
        buffer.anchor_before(offset)
    }

    #[allow(dead_code)]
    fn lsp_range_to_anchors(&self, range: lsp::Range, buffer: &Buffer) -> Range<Anchor> {
        let start_unclipped = point_from_lsp(range.start);
        let end_unclipped = point_from_lsp(range.end);

        let start_point = PointUtf16::new(
            start_unclipped.0.row.min(buffer.max_point_utf16().row),
            start_unclipped.0.column,
        );
        let end_point = PointUtf16::new(
            end_unclipped.0.row.min(buffer.max_point_utf16().row),
            end_unclipped.0.column,
        );

        let start_offset = buffer.point_utf16_to_offset(start_point);
        let end_offset = buffer.point_utf16_to_offset(end_point);

        let start = buffer.anchor_before(start_offset);
        let end = buffer.anchor_after(end_offset);
        start..end
    }
}

impl CompletionProvider for LspAdapter {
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
        let position = self.anchor_to_lsp_position(buffer_position, buffer_snapshot);
        let server = self.server.clone();
        let uri = self.file_uri.clone();
        let server_id = self.server_id();
        let buffer = buffer.clone();

        cx.spawn(async move |_, cx| {
            let params = lsp::CompletionParams {
                text_document_position: lsp::TextDocumentPositionParams {
                    text_document: lsp::TextDocumentIdentifier { uri },
                    position,
                },
                work_done_progress_params: Default::default(),
                partial_result_params: Default::default(),
                context: Some(trigger),
            };

            let response = server
                .request::<lsp::request::Completion>(params)
                .await
                .into_response()?;

            let items = match response {
                Some(lsp::CompletionResponse::Array(items)) => items,
                Some(lsp::CompletionResponse::List(list)) => list.items,
                None => vec![],
            };

            let zed_completions: Vec<Completion> = items
                .into_iter()
                .filter_map(|item| {
                    cx.read_entity(&buffer, |buffer, _| {
                        let (replace_range, new_text) = extract_completion_edit(&item, position, buffer);

                        let label = language::CodeLabel {
                            text: item.label.clone(),
                            runs: vec![],
                            filter_range: 0..item.label.len(),
                        };

                        Completion {
                            replace_range,
                            new_text,
                            label,
                            documentation: None,
                            source: CompletionSource::Lsp {
                                insert_range: None,
                                server_id,
                                lsp_completion: Box::new(item),
                                lsp_defaults: None,
                                resolved: false,
                            },
                            icon_path: None,
                            match_start: None,
                            snippet_deduplication_key: None,
                            insert_text_mode: None,
                            confirm: None,
                        }
                    })
                    .ok()
                })
                .collect();

            Ok(vec![CompletionResponse {
                completions: zed_completions,
                display_options: CompletionDisplayOptions::default(),
                is_incomplete: false,
            }])
        })
    }

    fn resolve_completions(
        &self,
        _buffer: Entity<Buffer>,
        completion_indices: Vec<usize>,
        completions: Rc<RefCell<Box<[Completion]>>>,
        cx: &mut Context<editor::Editor>,
    ) -> Task<Result<bool>> {
        let server = self.server.clone();

        cx.spawn(async move |_, _cx| {
            let mut did_resolve = false;

            for idx in completion_indices {
                let lsp_completion = {
                    let completions = completions.borrow();
                    let completion = &completions[idx];
                    if let CompletionSource::Lsp {
                        lsp_completion,
                        resolved,
                        ..
                    } = &completion.source
                    {
                        if *resolved {
                            continue;
                        }
                        Some((**lsp_completion).clone())
                    } else {
                        None
                    }
                };

                if let Some(lsp_completion) = lsp_completion {
                    let resolved = server
                        .request::<lsp::request::ResolveCompletionItem>(lsp_completion)
                        .await
                        .into_response();

                    if let Ok(resolved_item) = resolved {
                        let mut completions = completions.borrow_mut();
                        let completion = &mut completions[idx];

                        if let Some(docs) = resolved_item.documentation.clone() {
                            completion.documentation =
                                Some(project::lsp_store::CompletionDocumentation::from(docs));
                        }

                        if let CompletionSource::Lsp {
                            lsp_completion,
                            resolved,
                            ..
                        } = &mut completion.source
                        {
                            **lsp_completion = resolved_item;
                            *resolved = true;
                        }

                        did_resolve = true;
                    }
                }
            }

            Ok(did_resolve)
        })
    }

    fn apply_additional_edits_for_completion(
        &self,
        buffer: Entity<Buffer>,
        completions: Rc<RefCell<Box<[Completion]>>>,
        completion_index: usize,
        _push_to_history: bool,
        cx: &mut Context<editor::Editor>,
    ) -> Task<Result<Option<language::Transaction>>> {
        let completions_ref = completions.borrow();
        let completion = &completions_ref[completion_index];

        let additional_edits = if let CompletionSource::Lsp { lsp_completion, .. } =
            &completion.source
        {
            lsp_completion.additional_text_edits.clone()
        } else {
            None
        };

        let primary_range = completion.replace_range.clone();
        drop(completions_ref);

        let Some(edits) = additional_edits else {
            return Task::ready(Ok(None));
        };

        if edits.is_empty() {
            return Task::ready(Ok(None));
        }

        cx.spawn(async move |_, cx| {
            cx.update_entity(&buffer, |buffer, cx| {
                buffer.start_transaction();

                let mut sorted_edits: Vec<_> = edits
                    .into_iter()
                    .map(|edit| {
                        let start_unclipped = point_from_lsp(edit.range.start);
                        let end_unclipped = point_from_lsp(edit.range.end);

                        let start_point = PointUtf16::new(
                            start_unclipped.0.row.min(buffer.max_point_utf16().row),
                            start_unclipped.0.column,
                        );
                        let end_point = PointUtf16::new(
                            end_unclipped.0.row.min(buffer.max_point_utf16().row),
                            end_unclipped.0.column,
                        );

                        let start_offset = buffer.point_utf16_to_offset(start_point);
                        let end_offset = buffer.point_utf16_to_offset(end_point);

                        (start_offset..end_offset, edit.new_text)
                    })
                    .collect();

                sorted_edits.sort_by_key(|(range, _)| std::cmp::Reverse(range.start));

                let primary_start = primary_range.start.to_offset(buffer);
                let primary_end = primary_range.end.to_offset(buffer);

                for (range, new_text) in sorted_edits {
                    if range.start >= primary_end || range.end <= primary_start {
                        buffer.edit([(range, new_text)], None, cx);
                    }
                }

                buffer.end_transaction(cx);
            })?;

            Ok(None)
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

        let capabilities = self.server.capabilities();
        if let Some(provider) = &capabilities.completion_provider
            && let Some(trigger_chars) = &provider.trigger_characters
        {
            return trigger_chars.iter().any(|c| c == text);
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

fn extract_completion_edit(
    item: &lsp::CompletionItem,
    cursor_position: lsp::Position,
    buffer: &Buffer,
) -> (Range<Anchor>, String) {
    if let Some(text_edit) = &item.text_edit {
        match text_edit {
            lsp::CompletionTextEdit::Edit(edit) => {
                let start_unclipped = point_from_lsp(edit.range.start);
                let end_unclipped = point_from_lsp(edit.range.end);

                let start_point = PointUtf16::new(
                    start_unclipped.0.row.min(buffer.max_point_utf16().row),
                    start_unclipped.0.column,
                );
                let end_point = PointUtf16::new(
                    end_unclipped.0.row.min(buffer.max_point_utf16().row),
                    end_unclipped.0.column,
                );

                let start_offset = buffer.point_utf16_to_offset(start_point);
                let end_offset = buffer.point_utf16_to_offset(end_point);

                let start = buffer.anchor_before(start_offset);
                let end = buffer.anchor_after(end_offset);

                return (start..end, edit.new_text.clone());
            }
            lsp::CompletionTextEdit::InsertAndReplace(edit) => {
                let range = edit.insert;
                let start_unclipped = point_from_lsp(range.start);
                let end_unclipped = point_from_lsp(range.end);

                let start_point = PointUtf16::new(
                    start_unclipped.0.row.min(buffer.max_point_utf16().row),
                    start_unclipped.0.column,
                );
                let end_point = PointUtf16::new(
                    end_unclipped.0.row.min(buffer.max_point_utf16().row),
                    end_unclipped.0.column,
                );

                let start_offset = buffer.point_utf16_to_offset(start_point);
                let end_offset = buffer.point_utf16_to_offset(end_point);

                let start = buffer.anchor_before(start_offset);
                let end = buffer.anchor_after(end_offset);

                return (start..end, edit.new_text.clone());
            }
        }
    }

    let cursor_point = PointUtf16::new(cursor_position.line, cursor_position.character);
    let cursor_offset = buffer.point_utf16_to_offset(cursor_point);
    let cursor_anchor = buffer.anchor_before(cursor_offset);

    let new_text = item
        .insert_text
        .clone()
        .unwrap_or_else(|| item.label.clone());

    (cursor_anchor..cursor_anchor, new_text)
}

impl SemanticsProvider for LspAdapter {
    fn hover(
        &self,
        buffer: &Entity<Buffer>,
        position: Anchor,
        cx: &mut App,
    ) -> Option<Task<Option<Vec<Hover>>>> {
        let buffer_snapshot = buffer.read(cx);
        let lsp_position = self.anchor_to_lsp_position(position, buffer_snapshot);
        let server = self.server.clone();
        let uri = self.file_uri.clone();

        Some(cx.background_spawn(async move {
            let params = lsp::HoverParams {
                text_document_position_params: lsp::TextDocumentPositionParams {
                    text_document: lsp::TextDocumentIdentifier { uri },
                    position: lsp_position,
                },
                work_done_progress_params: Default::default(),
            };

            let response = server
                .request::<lsp::request::HoverRequest>(params)
                .await
                .into_response()
                .ok()
                .flatten()?;

            let contents = match response.contents {
                lsp::HoverContents::Scalar(content) => vec![convert_marked_string(content)],
                lsp::HoverContents::Array(contents) => {
                    contents.into_iter().map(convert_marked_string).collect()
                }
                lsp::HoverContents::Markup(markup) => {
                    vec![HoverBlock {
                        text: markup.value,
                        kind: if markup.kind == lsp::MarkupKind::Markdown {
                            HoverBlockKind::Markdown
                        } else {
                            HoverBlockKind::PlainText
                        },
                    }]
                }
            };

            if contents.is_empty() {
                None
            } else {
                Some(vec![Hover {
                    contents,
                    range: None,
                    language: None,
                }])
            }
        }))
    }

    fn definitions(
        &self,
        _buffer: &Entity<Buffer>,
        _position: Anchor,
        _kind: GotoDefinitionKind,
        _cx: &mut App,
    ) -> Option<Task<Result<Option<Vec<LocationLink>>>>> {
        None
    }

    fn document_highlights(
        &self,
        buffer: &Entity<Buffer>,
        position: Anchor,
        cx: &mut App,
    ) -> Option<Task<Result<Vec<DocumentHighlight>>>> {
        let buffer_snapshot = buffer.read(cx);
        let lsp_position = self.anchor_to_lsp_position(position, buffer_snapshot);
        let server = self.server.clone();
        let uri = self.file_uri.clone();
        let buffer = buffer.clone();

        Some(cx.spawn(async move |cx| {
            let params = lsp::DocumentHighlightParams {
                text_document_position_params: lsp::TextDocumentPositionParams {
                    text_document: lsp::TextDocumentIdentifier { uri },
                    position: lsp_position,
                },
                work_done_progress_params: Default::default(),
                partial_result_params: Default::default(),
            };

            let response = server
                .request::<lsp::request::DocumentHighlightRequest>(params)
                .await
                .into_response()?;

            let Some(highlights) = response else {
                return Ok(vec![]);
            };

            let result = cx.read_entity(&buffer, |buffer, _| {
                highlights
                    .into_iter()
                    .map(|h| {
                        let start_unclipped = point_from_lsp(h.range.start);
                        let end_unclipped = point_from_lsp(h.range.end);

                        let start_point = PointUtf16::new(
                            start_unclipped.0.row.min(buffer.max_point_utf16().row),
                            start_unclipped.0.column,
                        );
                        let end_point = PointUtf16::new(
                            end_unclipped.0.row.min(buffer.max_point_utf16().row),
                            end_unclipped.0.column,
                        );

                        let start_offset = buffer.point_utf16_to_offset(start_point);
                        let end_offset = buffer.point_utf16_to_offset(end_point);

                        let start = buffer.anchor_before(start_offset);
                        let end = buffer.anchor_after(end_offset);

                        DocumentHighlight {
                            range: start..end,
                            kind: h.kind.unwrap_or(lsp::DocumentHighlightKind::READ),
                        }
                    })
                    .collect()
            })?;

            Ok(result)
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
        buffer: &Entity<Buffer>,
        position: Anchor,
        cx: &mut App,
    ) -> Option<Task<Result<Option<Range<Anchor>>>>> {
        let buffer_snapshot = buffer.read(cx);
        let lsp_position = self.anchor_to_lsp_position(position, buffer_snapshot);
        let server = self.server.clone();
        let uri = self.file_uri.clone();
        let buffer = buffer.clone();

        Some(cx.spawn(async move |cx| {
            let params = lsp::TextDocumentPositionParams {
                text_document: lsp::TextDocumentIdentifier { uri },
                position: lsp_position,
            };

            let response = server
                .request::<lsp::request::PrepareRenameRequest>(params)
                .await
                .into_response()?;

            let Some(result) = response else {
                return Ok(None);
            };

            let range = match result {
                lsp::PrepareRenameResponse::Range(range) => range,
                lsp::PrepareRenameResponse::RangeWithPlaceholder { range, .. } => range,
                lsp::PrepareRenameResponse::DefaultBehavior { .. } => return Ok(None),
            };

            let anchor_range = cx.read_entity(&buffer, |buffer, _| {
                let start_unclipped = point_from_lsp(range.start);
                let end_unclipped = point_from_lsp(range.end);

                let start_point = PointUtf16::new(
                    start_unclipped.0.row.min(buffer.max_point_utf16().row),
                    start_unclipped.0.column,
                );
                let end_point = PointUtf16::new(
                    end_unclipped.0.row.min(buffer.max_point_utf16().row),
                    end_unclipped.0.column,
                );

                let start_offset = buffer.point_utf16_to_offset(start_point);
                let end_offset = buffer.point_utf16_to_offset(end_point);

                let start = buffer.anchor_before(start_offset);
                let end = buffer.anchor_after(end_offset);
                start..end
            })?;

            Ok(Some(anchor_range))
        }))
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

fn convert_marked_string(content: lsp::MarkedString) -> HoverBlock {
    match content {
        lsp::MarkedString::String(s) => HoverBlock {
            text: s,
            kind: HoverBlockKind::PlainText,
        },
        lsp::MarkedString::LanguageString(ls) => HoverBlock {
            text: ls.value,
            kind: HoverBlockKind::Code {
                language: ls.language,
            },
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;

    #[gpui::test]
    async fn test_lsp_adapter_creation(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let settings = settings::SettingsStore::test(cx);
            cx.set_global(settings);
            release_channel::init(semver::Version::new(0, 0, 0), cx);
        });

        let (server, _fake_server) = lsp::FakeLanguageServer::new(
            lsp::LanguageServerId(0),
            lsp::LanguageServerBinary {
                path: PathBuf::from("test-language-server"),
                arguments: vec![],
                env: None,
            },
            "test-server".to_string(),
            lsp::ServerCapabilities {
                completion_provider: Some(lsp::CompletionOptions::default()),
                hover_provider: Some(lsp::HoverProviderCapability::Simple(true)),
                ..Default::default()
            },
            &mut cx.to_async(),
        );

        let init_params = cx.update(|cx| server.default_initialize_params(false, cx));
        let configuration = Arc::new(lsp::DidChangeConfigurationParams {
            settings: serde_json::json!({}),
        });
        let server = cx
            .update(|cx| server.initialize(init_params, configuration, cx))
            .await
            .expect("server should initialize");

        let adapter = LspAdapter::new(server, PathBuf::from("/tmp/test.rs"));
        assert!(adapter.show_snippets(), "Adapter should support snippets");
    }

    #[gpui::test]
    async fn test_utf16_position_conversion(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let settings = settings::SettingsStore::test(cx);
            cx.set_global(settings);
            release_channel::init(semver::Version::new(0, 0, 0), cx);
        });

        let (server, _fake_server) = lsp::FakeLanguageServer::new(
            lsp::LanguageServerId(0),
            lsp::LanguageServerBinary {
                path: PathBuf::from("test-language-server"),
                arguments: vec![],
                env: None,
            },
            "test-server".to_string(),
            lsp::ServerCapabilities::default(),
            &mut cx.to_async(),
        );

        let init_params = cx.update(|cx| server.default_initialize_params(false, cx));
        let configuration = Arc::new(lsp::DidChangeConfigurationParams {
            settings: serde_json::json!({}),
        });
        let server = cx
            .update(|cx| server.initialize(init_params, configuration, cx))
            .await
            .unwrap();

        let adapter = LspAdapter::new(server, PathBuf::from("/tmp/test.rs"));

        let buffer = cx.new(|cx| language::Buffer::local("hello 🎉 world", cx));

        cx.update(|cx| {
            let buffer = buffer.read(cx);
            let anchor = buffer.anchor_before(10);
            let lsp_pos = adapter.anchor_to_lsp_position(anchor, buffer);
            assert_eq!(lsp_pos.line, 0);
            assert!(lsp_pos.character >= 8);
        });
    }
}
