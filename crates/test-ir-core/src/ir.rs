use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceSpan {
    pub file: PathBuf,
    pub line: usize,
    pub col: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SetupActionAtom {
    pub kind: String,
    pub target: String,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetupAction {
    pub atom: SetupActionAtom,
    pub span: SourceSpan,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PredicateAtom {
    pub kind: String,
    pub lhs: String,
    pub rhs: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Predicate {
    pub atom: PredicateAtom,
    pub span: SourceSpan,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NormalizedTestCase {
    pub key: String,
    pub raw_name: String,
    pub normalized_name: String,
    pub source_span: SourceSpan,
    pub setup_actions: Vec<SetupAction>,
    pub predicates: Vec<Predicate>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompileError {
    pub code: String,
    pub message: String,
    pub span: Option<SourceSpan>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SuiteIr {
    pub plugin_id: String,
    pub root: PathBuf,
    pub tests: Vec<NormalizedTestCase>,
    pub compile_errors: Vec<CompileError>,
}
