use std::path::PathBuf;

#[derive(Debug, Clone, Copy)]
pub struct LspPosition {
    pub line: u32,
    pub character: u32,
}

#[derive(Debug, Clone)]
pub struct LspRange {
    pub start: LspPosition,
    pub end: LspPosition,
}

#[derive(Debug, Clone)]
pub struct LspLocation {
    pub path: PathBuf,
    pub range: LspRange,
}

#[derive(Debug, Clone)]
pub struct LspCompletion {
    pub label: String,
    pub kind: LspCompletionKind,
    pub detail: Option<String>,
    pub documentation: Option<String>,
    pub insert_text: Option<String>,
    pub insert_text_format: InsertTextFormat,
    pub text_edit: Option<LspTextEdit>,
    pub additional_text_edits: Vec<LspTextEdit>,
    pub sort_text: Option<String>,
    pub filter_text: Option<String>,
    pub lsp_completion: lsp::CompletionItem,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum LspCompletionKind {
    #[default]
    Text,
    Method,
    Function,
    Constructor,
    Field,
    Variable,
    Class,
    Interface,
    Module,
    Property,
    Unit,
    Value,
    Enum,
    Keyword,
    Snippet,
    Color,
    File,
    Reference,
    Folder,
    EnumMember,
    Constant,
    Struct,
    Event,
    Operator,
    TypeParameter,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum InsertTextFormat {
    #[default]
    PlainText,
    Snippet,
}

#[derive(Debug, Clone)]
pub struct LspTextEdit {
    pub range: LspRange,
    pub new_text: String,
}

#[derive(Debug, Clone)]
pub struct LspHover {
    pub contents: Vec<LspHoverContent>,
    pub range: Option<LspRange>,
}

#[derive(Debug, Clone)]
pub enum LspHoverContent {
    Text(String),
    Markdown(String),
    Code { language: String, value: String },
}

#[derive(Debug, Clone)]
pub struct LspDiagnostic {
    pub range: LspRange,
    pub severity: LspDiagnosticSeverity,
    pub code: Option<String>,
    pub source: Option<String>,
    pub message: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum LspDiagnosticSeverity {
    #[default]
    Error,
    Warning,
    Information,
    Hint,
}

#[derive(Debug, Clone)]
pub struct LspDocumentHighlight {
    pub range: LspRange,
    pub kind: LspDocumentHighlightKind,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum LspDocumentHighlightKind {
    #[default]
    Text,
    Read,
    Write,
}

#[derive(Debug, Clone, Default)]
pub struct LspWorkspaceEdit {
    pub changes: Vec<(PathBuf, Vec<LspTextEdit>)>,
}

#[derive(Debug, Clone)]
pub struct LspInlayHint {
    pub position: LspPosition,
    pub label: String,
    pub kind: LspInlayHintKind,
    pub padding_left: bool,
    pub padding_right: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum LspInlayHintKind {
    #[default]
    Type,
    Parameter,
}

#[derive(Debug, Clone)]
pub enum CompletionTrigger {
    Invoked,
    Character(char),
    TriggerForIncomplete,
}

impl From<lsp::CompletionItemKind> for LspCompletionKind {
    fn from(kind: lsp::CompletionItemKind) -> Self {
        match kind {
            lsp::CompletionItemKind::METHOD => LspCompletionKind::Method,
            lsp::CompletionItemKind::FUNCTION => LspCompletionKind::Function,
            lsp::CompletionItemKind::CONSTRUCTOR => LspCompletionKind::Constructor,
            lsp::CompletionItemKind::FIELD => LspCompletionKind::Field,
            lsp::CompletionItemKind::VARIABLE => LspCompletionKind::Variable,
            lsp::CompletionItemKind::CLASS => LspCompletionKind::Class,
            lsp::CompletionItemKind::INTERFACE => LspCompletionKind::Interface,
            lsp::CompletionItemKind::MODULE => LspCompletionKind::Module,
            lsp::CompletionItemKind::PROPERTY => LspCompletionKind::Property,
            lsp::CompletionItemKind::UNIT => LspCompletionKind::Unit,
            lsp::CompletionItemKind::VALUE => LspCompletionKind::Value,
            lsp::CompletionItemKind::ENUM => LspCompletionKind::Enum,
            lsp::CompletionItemKind::KEYWORD => LspCompletionKind::Keyword,
            lsp::CompletionItemKind::SNIPPET => LspCompletionKind::Snippet,
            lsp::CompletionItemKind::COLOR => LspCompletionKind::Color,
            lsp::CompletionItemKind::FILE => LspCompletionKind::File,
            lsp::CompletionItemKind::REFERENCE => LspCompletionKind::Reference,
            lsp::CompletionItemKind::FOLDER => LspCompletionKind::Folder,
            lsp::CompletionItemKind::ENUM_MEMBER => LspCompletionKind::EnumMember,
            lsp::CompletionItemKind::CONSTANT => LspCompletionKind::Constant,
            lsp::CompletionItemKind::STRUCT => LspCompletionKind::Struct,
            lsp::CompletionItemKind::EVENT => LspCompletionKind::Event,
            lsp::CompletionItemKind::OPERATOR => LspCompletionKind::Operator,
            lsp::CompletionItemKind::TYPE_PARAMETER => LspCompletionKind::TypeParameter,
            _ => LspCompletionKind::Text,
        }
    }
}

impl From<lsp::InsertTextFormat> for InsertTextFormat {
    fn from(format: lsp::InsertTextFormat) -> Self {
        match format {
            lsp::InsertTextFormat::SNIPPET => InsertTextFormat::Snippet,
            _ => InsertTextFormat::PlainText,
        }
    }
}

impl From<lsp::DiagnosticSeverity> for LspDiagnosticSeverity {
    fn from(severity: lsp::DiagnosticSeverity) -> Self {
        match severity {
            lsp::DiagnosticSeverity::ERROR => LspDiagnosticSeverity::Error,
            lsp::DiagnosticSeverity::WARNING => LspDiagnosticSeverity::Warning,
            lsp::DiagnosticSeverity::INFORMATION => LspDiagnosticSeverity::Information,
            lsp::DiagnosticSeverity::HINT => LspDiagnosticSeverity::Hint,
            _ => LspDiagnosticSeverity::Error,
        }
    }
}

impl From<lsp::DocumentHighlightKind> for LspDocumentHighlightKind {
    fn from(kind: lsp::DocumentHighlightKind) -> Self {
        match kind {
            lsp::DocumentHighlightKind::READ => LspDocumentHighlightKind::Read,
            lsp::DocumentHighlightKind::WRITE => LspDocumentHighlightKind::Write,
            _ => LspDocumentHighlightKind::Text,
        }
    }
}

impl From<lsp::InlayHintKind> for LspInlayHintKind {
    fn from(kind: lsp::InlayHintKind) -> Self {
        match kind {
            lsp::InlayHintKind::TYPE => LspInlayHintKind::Type,
            lsp::InlayHintKind::PARAMETER => LspInlayHintKind::Parameter,
            _ => LspInlayHintKind::Type,
        }
    }
}

pub fn convert_lsp_range(range: lsp::Range) -> LspRange {
    LspRange {
        start: LspPosition {
            line: range.start.line,
            character: range.start.character,
        },
        end: LspPosition {
            line: range.end.line,
            character: range.end.character,
        },
    }
}

pub fn convert_lsp_completion(item: lsp::CompletionItem) -> LspCompletion {
    LspCompletion {
        label: item.label.clone(),
        kind: item.kind.map(Into::into).unwrap_or_default(),
        detail: item.detail.clone(),
        documentation: item.documentation.as_ref().map(|d| match d {
            lsp::Documentation::String(s) => s.clone(),
            lsp::Documentation::MarkupContent(m) => m.value.clone(),
        }),
        insert_text: item.insert_text.clone(),
        insert_text_format: item
            .insert_text_format
            .map(Into::into)
            .unwrap_or_default(),
        text_edit: item.text_edit.as_ref().map(|e| match e {
            lsp::CompletionTextEdit::Edit(edit) => LspTextEdit {
                range: convert_lsp_range(edit.range),
                new_text: edit.new_text.clone(),
            },
            lsp::CompletionTextEdit::InsertAndReplace(edit) => LspTextEdit {
                range: convert_lsp_range(edit.insert),
                new_text: edit.new_text.clone(),
            },
        }),
        additional_text_edits: item
            .additional_text_edits
            .as_ref()
            .map(|edits| {
                edits
                    .iter()
                    .map(|e| LspTextEdit {
                        range: convert_lsp_range(e.range),
                        new_text: e.new_text.clone(),
                    })
                    .collect()
            })
            .unwrap_or_default(),
        sort_text: item.sort_text.clone(),
        filter_text: item.filter_text.clone(),
        lsp_completion: item,
    }
}

pub fn convert_lsp_hover(hover: lsp::Hover) -> LspHover {
    let contents = match hover.contents {
        lsp::HoverContents::Scalar(content) => vec![convert_marked_string(content)],
        lsp::HoverContents::Array(contents) => {
            contents.into_iter().map(convert_marked_string).collect()
        }
        lsp::HoverContents::Markup(markup) => {
            vec![if markup.kind == lsp::MarkupKind::Markdown {
                LspHoverContent::Markdown(markup.value)
            } else {
                LspHoverContent::Text(markup.value)
            }]
        }
    };

    LspHover {
        contents,
        range: hover.range.map(convert_lsp_range),
    }
}

fn convert_marked_string(content: lsp::MarkedString) -> LspHoverContent {
    match content {
        lsp::MarkedString::String(s) => LspHoverContent::Text(s),
        lsp::MarkedString::LanguageString(ls) => LspHoverContent::Code {
            language: ls.language,
            value: ls.value,
        },
    }
}

pub fn convert_lsp_location(location: lsp::Location) -> Option<LspLocation> {
    location.uri.to_file_path().ok().map(|path| LspLocation {
        path,
        range: convert_lsp_range(location.range),
    })
}

pub fn convert_lsp_diagnostic(diagnostic: lsp::Diagnostic) -> LspDiagnostic {
    LspDiagnostic {
        range: convert_lsp_range(diagnostic.range),
        severity: diagnostic
            .severity
            .map(Into::into)
            .unwrap_or(LspDiagnosticSeverity::Error),
        code: diagnostic.code.map(|c| match c {
            lsp::NumberOrString::Number(n) => n.to_string(),
            lsp::NumberOrString::String(s) => s,
        }),
        source: diagnostic.source,
        message: diagnostic.message,
    }
}

pub fn convert_lsp_document_highlight(highlight: lsp::DocumentHighlight) -> LspDocumentHighlight {
    LspDocumentHighlight {
        range: convert_lsp_range(highlight.range),
        kind: highlight.kind.map(Into::into).unwrap_or_default(),
    }
}
