use std::cell::RefCell;
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::str::FromStr;
use std::sync::{Arc, LazyLock};

use anyhow::Result;
use collections::{HashMap, HashSet};
use editor::{CompletionProvider, GotoDefinitionKind, SemanticsProvider};
use gpui::{App, AppContext as _, Context, Entity, Task, Window};
use language::{
    point_from_lsp, point_to_lsp, Anchor, Buffer, BufferId, BufferRow, Location, PointUtf16,
    ToOffset, ToPointUtf16 as _,
};
use lsp::LanguageServer;
use lsp::LanguageServerId;
use multi_buffer::ExcerptId;
use parking_lot::Mutex;
use project::{
    lsp_store::CacheInlayHints, Completion, CompletionDisplayOptions, CompletionResponse,
    CompletionSource, DocumentHighlight, Hover, HoverBlock, HoverBlockKind, InlayHint,
    InvalidationStrategy, LocationLink, ProjectTransaction,
};
use text::Bias;

/// Registry of cross-file buffer paths.
/// When LspAdapter creates a buffer for a cross-file definition, it stores the
/// source file path here so that ZWindow can look it up when navigating.
static CROSS_FILE_BUFFER_PATHS: LazyLock<Mutex<HashMap<BufferId, PathBuf>>> =
    LazyLock::new(|| Mutex::new(HashMap::default()));

/// Registers a cross-file buffer's source path.
pub fn register_cross_file_buffer(buffer_id: BufferId, path: PathBuf) {
    CROSS_FILE_BUFFER_PATHS.lock().insert(buffer_id, path);
}

/// Looks up and removes the source path for a cross-file buffer.
pub fn take_cross_file_buffer_path(buffer_id: BufferId) -> Option<PathBuf> {
    CROSS_FILE_BUFFER_PATHS.lock().remove(&buffer_id)
}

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
        let point = buffer.clip_point_utf16(point_from_lsp(position), Bias::Left);
        buffer.anchor_before(point)
    }

    pub fn code_actions(
        &self,
        buffer: &Entity<Buffer>,
        range: Range<Anchor>,
        cx: &App,
    ) -> Task<Result<Vec<lsp::CodeAction>>> {
        if self.server.capabilities().code_action_provider.is_none() {
            return Task::ready(Ok(vec![]));
        }

        let buffer_snapshot = buffer.read(cx);
        let start = self.anchor_to_lsp_position(range.start, buffer_snapshot);
        let end = self.anchor_to_lsp_position(range.end, buffer_snapshot);
        let server = self.server.clone();
        let uri = self.file_uri.clone();

        cx.background_spawn(async move {
            let params = lsp::CodeActionParams {
                text_document: lsp::TextDocumentIdentifier { uri },
                range: lsp::Range { start, end },
                context: lsp::CodeActionContext::default(),
                work_done_progress_params: Default::default(),
                partial_result_params: Default::default(),
            };

            let response = server
                .request::<lsp::request::CodeActionRequest>(params)
                .await
                .into_response()?;

            let code_actions = response
                .unwrap_or_default()
                .into_iter()
                .filter_map(|a| match a {
                    lsp::CodeActionOrCommand::CodeAction(action) => Some(action),
                    lsp::CodeActionOrCommand::Command(_) => None,
                })
                .collect();

            Ok(code_actions)
        })
    }

    pub fn apply_code_action(
        &self,
        action: &lsp::CodeAction,
        buffer: &Entity<Buffer>,
        cx: &mut App,
    ) -> Task<Result<()>> {
        let server = self.server.clone();
        let buffer = buffer.clone();
        let action = action.clone();
        let file_uri = self.file_uri.clone();

        cx.spawn(async move |cx| {
            let resolved_action = if action.edit.is_none() && action.data.is_some() {
                server
                    .request::<lsp::request::CodeActionResolveRequest>(action.clone())
                    .await
                    .into_response()
                    .unwrap_or(action)
            } else {
                action
            };

            if let Some(workspace_edit) = resolved_action.edit {
                apply_workspace_edit(&workspace_edit, &file_uri, &buffer, cx)?;
            }

            Ok(())
        })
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

            let (items, lsp_defaults) = match response {
                Some(lsp::CompletionResponse::Array(items)) => (items, None),
                Some(lsp::CompletionResponse::List(list)) => {
                    (list.items, list.item_defaults.map(Arc::new))
                }
                None => (vec![], None),
            };

            let zed_completions: Vec<Completion> = items
                .into_iter()
                .filter_map(|item| {
                    let lsp_defaults = lsp_defaults.clone();
                    cx.read_entity(&buffer, |buffer, _| {
                        let edit_info =
                            extract_completion_edit(&item, position, buffer, lsp_defaults.as_ref());

                        let label = language::CodeLabel {
                            text: item.label.clone(),
                            runs: vec![],
                            filter_range: 0..item.label.len(),
                        };

                        Completion {
                            replace_range: edit_info.replace_range,
                            new_text: edit_info.new_text,
                            label,
                            documentation: None,
                            source: CompletionSource::Lsp {
                                insert_range: edit_info.insert_range,
                                server_id,
                                lsp_completion: Box::new(item.clone()),
                                lsp_defaults: lsp_defaults.clone(),
                                resolved: false,
                            },
                            icon_path: None,
                            match_start: None,
                            snippet_deduplication_key: None,
                            insert_text_mode: item.insert_text_mode,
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
                        let start_point =
                            buffer.clip_point_utf16(point_from_lsp(edit.range.start), Bias::Left);
                        let end_point =
                            buffer.clip_point_utf16(point_from_lsp(edit.range.end), Bias::Left);

                        let start_offset = start_point.to_offset(buffer);
                        let end_offset = end_point.to_offset(buffer);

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

pub struct CompletionEditInfo {
    pub replace_range: Range<Anchor>,
    pub insert_range: Option<Range<Anchor>>,
    pub new_text: String,
}

pub(crate) fn extract_completion_edit(
    item: &lsp::CompletionItem,
    cursor_position: lsp::Position,
    buffer: &Buffer,
    defaults: Option<&Arc<lsp::CompletionListItemDefaults>>,
) -> CompletionEditInfo {
    if let Some(text_edit) = &item.text_edit {
        match text_edit {
            lsp::CompletionTextEdit::Edit(edit) => {
                let range = lsp_range_to_anchor_range(edit.range, buffer);
                return CompletionEditInfo {
                    replace_range: range.clone(),
                    insert_range: Some(range),
                    new_text: edit.new_text.clone(),
                };
            }
            lsp::CompletionTextEdit::InsertAndReplace(edit) => {
                let replace_range = lsp_range_to_anchor_range(edit.replace, buffer);
                let insert_range = lsp_range_to_anchor_range(edit.insert, buffer);
                return CompletionEditInfo {
                    replace_range,
                    insert_range: Some(insert_range),
                    new_text: edit.new_text.clone(),
                };
            }
        }
    }

    if let Some(defaults) = defaults
        && let Some(edit_range) = &defaults.edit_range
    {
        let new_text = item
            .text_edit_text
            .clone()
            .or_else(|| item.insert_text.clone())
            .unwrap_or_else(|| item.label.clone());

        match edit_range {
            lsp::CompletionListItemDefaultsEditRange::Range(range) => {
                let anchor_range = lsp_range_to_anchor_range(*range, buffer);
                return CompletionEditInfo {
                    replace_range: anchor_range.clone(),
                    insert_range: Some(anchor_range),
                    new_text,
                };
            }
            lsp::CompletionListItemDefaultsEditRange::InsertAndReplace { insert, replace } => {
                let replace_range = lsp_range_to_anchor_range(*replace, buffer);
                let insert_range = lsp_range_to_anchor_range(*insert, buffer);
                return CompletionEditInfo {
                    replace_range,
                    insert_range: Some(insert_range),
                    new_text,
                };
            }
        }
    }

    let cursor_point = buffer.clip_point_utf16(
        text::Unclipped(PointUtf16::new(cursor_position.line, cursor_position.character)),
        Bias::Left,
    );
    let cursor_anchor = buffer.anchor_before(cursor_point);

    let new_text = item
        .insert_text
        .clone()
        .unwrap_or_else(|| item.label.clone());

    CompletionEditInfo {
        replace_range: cursor_anchor..cursor_anchor,
        insert_range: None,
        new_text,
    }
}

fn lsp_range_to_anchor_range(range: lsp::Range, buffer: &Buffer) -> Range<Anchor> {
    let start_point = buffer.clip_point_utf16(point_from_lsp(range.start), Bias::Left);
    let end_point = buffer.clip_point_utf16(point_from_lsp(range.end), Bias::Left);

    let start = buffer.anchor_after(start_point);
    let end = buffer.anchor_before(end_point);
    start..end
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
        buffer: &Entity<Buffer>,
        position: Anchor,
        kind: GotoDefinitionKind,
        cx: &mut App,
    ) -> Option<Task<Result<Option<Vec<LocationLink>>>>> {
        let buffer_snapshot = buffer.read(cx);
        let lsp_position = self.anchor_to_lsp_position(position, buffer_snapshot);
        let server = self.server.clone();
        let uri = self.file_uri.clone();
        let buffer = buffer.clone();

        Some(cx.spawn(async move |cx| {
            let debug_gd = std::env::var_os("Z_DEBUG_GD").is_some();
            if debug_gd {
                eprintln!(
                    "[gd] request: uri={} pos={:?}",
                    uri.as_str(),
                    lsp_position
                );
            }
            let params = lsp::GotoDefinitionParams {
                text_document_position_params: lsp::TextDocumentPositionParams {
                    text_document: lsp::TextDocumentIdentifier { uri: uri.clone() },
                    position: lsp_position,
                },
                work_done_progress_params: Default::default(),
                partial_result_params: Default::default(),
            };

            let response = match kind {
                GotoDefinitionKind::Symbol => {
                    server
                        .request::<lsp::request::GotoDefinition>(params)
                        .await
                        .into_response()?
                }
                GotoDefinitionKind::Declaration => {
                    server
                        .request::<lsp::request::GotoDeclaration>(params)
                        .await
                        .into_response()?
                }
                GotoDefinitionKind::Type => {
                    server
                        .request::<lsp::request::GotoTypeDefinition>(params)
                        .await
                        .into_response()?
                }
                GotoDefinitionKind::Implementation => {
                    server
                        .request::<lsp::request::GotoImplementation>(params)
                        .await
                        .into_response()?
                }
            };

            if response.is_none() && debug_gd {
                eprintln!("[gd] response: none");
            }
            let Some(response) = response else {
                return Ok(None);
            };

            let lsp_locations = match response {
                lsp::GotoDefinitionResponse::Scalar(loc) => vec![loc],
                lsp::GotoDefinitionResponse::Array(locs) => locs,
                lsp::GotoDefinitionResponse::Link(links) => {
                    links
                        .into_iter()
                        .map(|link| lsp::Location {
                            uri: link.target_uri,
                            range: link.target_selection_range,
                        })
                        .collect()
                }
            };

            let (same_file, cross_file): (Vec<_>, Vec<_>) = lsp_locations
                .into_iter()
                .partition(|loc| loc.uri == uri);
            if debug_gd {
                eprintln!(
                    "[gd] response: same_file={} cross_file={}",
                    same_file.len(),
                    cross_file.len()
                );
            }

            let mut links = Vec::new();

            // Handle same-file locations
            if !same_file.is_empty() {
                let same_file_links = cx.read_entity(&buffer, |buffer_snapshot, _| {
                    same_file
                        .into_iter()
                        .map(|loc| {
                            let range = lsp_range_to_anchor_range(loc.range, buffer_snapshot);
                            LocationLink {
                                origin: None,
                                target: Location {
                                    buffer: buffer.clone(),
                                    range,
                                },
                            }
                        })
                        .collect::<Vec<_>>()
                })?;
                links.extend(same_file_links);
            }

            // Handle cross-file locations by creating buffers for them
            for loc in cross_file {
                if let Ok(path) = loc.uri.to_file_path()
                    && let Ok(content) = std::fs::read_to_string(&path)
                {
                    let target_buffer = cx.new(|cx| language::Buffer::local(content, cx))?;
                    // Register the buffer's source path so ZWindow can find it when navigating
                    let buffer_id = cx.read_entity(&target_buffer, |buf, _| buf.remote_id())?;
                    register_cross_file_buffer(buffer_id, path);
                    let range = cx.read_entity(&target_buffer, |buffer_snapshot, _| {
                        lsp_range_to_anchor_range(loc.range, buffer_snapshot)
                    })?;
                    links.push(LocationLink {
                        origin: None,
                        target: Location {
                            buffer: target_buffer,
                            range,
                        },
                    });
                }
            }

            if links.is_empty() {
                Ok(None)
            } else {
                Ok(Some(links))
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
                        let start =
                            buffer.clip_point_utf16(point_from_lsp(h.range.start), Bias::Left);
                        let end =
                            buffer.clip_point_utf16(point_from_lsp(h.range.end), Bias::Left);

                        DocumentHighlight {
                            range: buffer.anchor_after(start)..buffer.anchor_before(end),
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
                lsp_range_to_anchor_range(range, buffer)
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

fn apply_workspace_edit(
    edit: &lsp::WorkspaceEdit,
    file_uri: &lsp::Uri,
    buffer: &Entity<Buffer>,
    cx: &mut gpui::AsyncApp,
) -> Result<()> {
    if let Some(changes) = &edit.changes {
        for (uri, text_edits) in changes {
            if uri != file_uri {
                continue;
            }
            cx.update_entity(buffer, |buffer, cx| {
                buffer.start_transaction();

                let mut sorted_edits: Vec<_> = text_edits
                    .iter()
                    .map(|edit| {
                        let start_point =
                            buffer.clip_point_utf16(point_from_lsp(edit.range.start), Bias::Left);
                        let end_point =
                            buffer.clip_point_utf16(point_from_lsp(edit.range.end), Bias::Left);
                        let start_offset = start_point.to_offset(buffer);
                        let end_offset = end_point.to_offset(buffer);
                        (start_offset..end_offset, edit.new_text.clone())
                    })
                    .collect();

                sorted_edits.sort_by_key(|(range, _)| std::cmp::Reverse(range.start));

                for (range, new_text) in sorted_edits {
                    buffer.edit([(range, new_text)], None, cx);
                }

                buffer.end_transaction(cx);
            })?;
        }
    }

    if let Some(document_changes) = &edit.document_changes {
        match document_changes {
            lsp::DocumentChanges::Edits(edits) => {
                for edit in edits {
                    if &edit.text_document.uri != file_uri {
                        continue;
                    }
                    cx.update_entity(buffer, |buffer, cx| {
                        buffer.start_transaction();

                        let mut sorted_edits: Vec<_> = edit
                            .edits
                            .iter()
                            .filter_map(|e| match e {
                                lsp::Edit::Plain(text_edit) => Some(text_edit),
                                lsp::Edit::Annotated(annotated) => Some(&annotated.text_edit),
                                lsp::Edit::Snippet(_) => None,
                            })
                            .map(|text_edit| {
                                let start_point = buffer.clip_point_utf16(
                                    point_from_lsp(text_edit.range.start),
                                    Bias::Left,
                                );
                                let end_point = buffer.clip_point_utf16(
                                    point_from_lsp(text_edit.range.end),
                                    Bias::Left,
                                );
                                let start_offset = start_point.to_offset(buffer);
                                let end_offset = end_point.to_offset(buffer);
                                (start_offset..end_offset, text_edit.new_text.clone())
                            })
                            .collect();

                        sorted_edits.sort_by_key(|(range, _)| std::cmp::Reverse(range.start));

                        for (range, new_text) in sorted_edits {
                            buffer.edit([(range, new_text)], None, cx);
                        }

                        buffer.end_transaction(cx);
                    })?;
                }
            }
            lsp::DocumentChanges::Operations(_) => {}
        }
    }

    Ok(())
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

    #[gpui::test]
    async fn test_extract_completion_edit_with_text_edit(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let settings = settings::SettingsStore::test(cx);
            cx.set_global(settings);
        });

        let buffer = cx.new(|cx| language::Buffer::local("hello world", cx));

        cx.update(|cx| {
            let buffer = buffer.read(cx);
            let item = lsp::CompletionItem {
                label: "hello_fn".to_string(),
                text_edit: Some(lsp::CompletionTextEdit::Edit(lsp::TextEdit {
                    range: lsp::Range {
                        start: lsp::Position { line: 0, character: 0 },
                        end: lsp::Position { line: 0, character: 5 },
                    },
                    new_text: "hello_fn()".to_string(),
                })),
                ..Default::default()
            };

            let cursor_pos = lsp::Position { line: 0, character: 5 };
            let edit_info = extract_completion_edit(&item, cursor_pos, buffer, None);

            assert_eq!(edit_info.replace_range.start.to_offset(buffer), 0);
            assert_eq!(edit_info.replace_range.end.to_offset(buffer), 5);
            assert_eq!(edit_info.new_text, "hello_fn()");
            assert!(edit_info.insert_range.is_some());
        });
    }

    #[gpui::test]
    async fn test_extract_completion_edit_insert_and_replace(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let settings = settings::SettingsStore::test(cx);
            cx.set_global(settings);
        });

        let buffer = cx.new(|cx| language::Buffer::local("pri_suffix", cx));

        cx.update(|cx| {
            let buffer = buffer.read(cx);
            let item = lsp::CompletionItem {
                label: "println!".to_string(),
                text_edit: Some(lsp::CompletionTextEdit::InsertAndReplace(
                    lsp::InsertReplaceEdit {
                        new_text: "println!()".to_string(),
                        insert: lsp::Range {
                            start: lsp::Position { line: 0, character: 0 },
                            end: lsp::Position { line: 0, character: 3 },
                        },
                        replace: lsp::Range {
                            start: lsp::Position { line: 0, character: 0 },
                            end: lsp::Position { line: 0, character: 10 },
                        },
                    },
                )),
                ..Default::default()
            };

            let cursor_pos = lsp::Position { line: 0, character: 3 };
            let edit_info = extract_completion_edit(&item, cursor_pos, buffer, None);

            // Replace range should use the replace range (0-10), not insert range (0-3)
            assert_eq!(edit_info.replace_range.start.to_offset(buffer), 0);
            assert_eq!(edit_info.replace_range.end.to_offset(buffer), 10);
            assert_eq!(edit_info.new_text, "println!()");

            // Insert range should still be stored separately
            let insert_range = edit_info.insert_range.unwrap();
            assert_eq!(insert_range.start.to_offset(buffer), 0);
            assert_eq!(insert_range.end.to_offset(buffer), 3);
        });
    }

    #[gpui::test]
    async fn test_extract_completion_edit_fallback_to_insert_text(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let settings = settings::SettingsStore::test(cx);
            cx.set_global(settings);
        });

        let buffer = cx.new(|cx| language::Buffer::local("pri", cx));

        cx.update(|cx| {
            let buffer = buffer.read(cx);
            // No textEdit, should use insertText at cursor position
            let item = lsp::CompletionItem {
                label: "println!".to_string(),
                insert_text: Some("println!()".to_string()),
                ..Default::default()
            };

            let cursor_pos = lsp::Position { line: 0, character: 3 };
            let edit_info = extract_completion_edit(&item, cursor_pos, buffer, None);

            // Range should be cursor..cursor (insertion point, not replacement)
            assert_eq!(edit_info.replace_range.start.to_offset(buffer), 3);
            assert_eq!(edit_info.replace_range.end.to_offset(buffer), 3);
            assert_eq!(edit_info.new_text, "println!()");
            assert!(edit_info.insert_range.is_none());
        });
    }

    #[gpui::test]
    async fn test_extract_completion_edit_fallback_to_label(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let settings = settings::SettingsStore::test(cx);
            cx.set_global(settings);
        });

        let buffer = cx.new(|cx| language::Buffer::local("test", cx));

        cx.update(|cx| {
            let buffer = buffer.read(cx);
            // No textEdit and no insertText, should use label
            let item = lsp::CompletionItem {
                label: "test_function".to_string(),
                ..Default::default()
            };

            let cursor_pos = lsp::Position { line: 0, character: 4 };
            let edit_info = extract_completion_edit(&item, cursor_pos, buffer, None);

            assert_eq!(edit_info.replace_range.start.to_offset(buffer), 4);
            assert_eq!(edit_info.replace_range.end.to_offset(buffer), 4);
            assert_eq!(edit_info.new_text, "test_function");
        });
    }

    #[gpui::test]
    async fn test_extract_completion_edit_with_list_defaults(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let settings = settings::SettingsStore::test(cx);
            cx.set_global(settings);
        });

        let buffer = cx.new(|cx| language::Buffer::local("pri", cx));

        cx.update(|cx| {
            let buffer = buffer.read(cx);
            // Item with no textEdit but with list defaults
            let item = lsp::CompletionItem {
                label: "println!".to_string(),
                insert_text: Some("println!()".to_string()),
                ..Default::default()
            };

            let defaults = Arc::new(lsp::CompletionListItemDefaults {
                edit_range: Some(lsp::CompletionListItemDefaultsEditRange::Range(
                    lsp::Range {
                        start: lsp::Position { line: 0, character: 0 },
                        end: lsp::Position { line: 0, character: 3 },
                    },
                )),
                ..Default::default()
            });

            let cursor_pos = lsp::Position { line: 0, character: 3 };
            let edit_info = extract_completion_edit(&item, cursor_pos, buffer, Some(&defaults));

            // Should use the default range from list defaults
            assert_eq!(edit_info.replace_range.start.to_offset(buffer), 0);
            assert_eq!(edit_info.replace_range.end.to_offset(buffer), 3);
            assert_eq!(edit_info.new_text, "println!()");
            assert!(edit_info.insert_range.is_some());
        });
    }
}
