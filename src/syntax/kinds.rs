//! The kind table: every token and node kind, with rust-analyzer's names and order.
//!
//! Ported from rust-analyzer `crates/parser/src/syntax_kind/generated.rs` and
//! `crates/parser/src/syntax_kind.rs` (MIT OR Apache-2.0, see NOTICE). The upstream file is
//! generated from `rust.ungram`; this one is maintained by hand in the same order so that kind
//! values match upstream.

use super::Edition;

macro_rules! define_kinds {
    ($($name:ident),* $(,)?) => {
        /// A token or node kind. Names and order follow rust-analyzer's `SyntaxKind`.
        #[allow(non_camel_case_types, clippy::upper_case_acronyms)]
        #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        #[repr(u16)]
        pub enum SyntaxKind {
            $($name,)*
            #[doc(hidden)]
            __LAST,
        }

        /// Kind names, indexed by kind value.
        const NAMES: &[&str] = &[$(stringify!($name),)*];

        /// Every kind in value order (without `__LAST`).
        const ALL: &[SyntaxKind] = &[$(SyntaxKind::$name,)*];
    };
}

define_kinds! {
    TOMBSTONE, EOF, DOLLAR, SEMICOLON, COMMA, L_PAREN, R_PAREN, L_CURLY, R_CURLY, L_BRACK, R_BRACK,
    L_ANGLE, R_ANGLE, AT, POUND, TILDE, QUESTION, AMP, PIPE, PLUS, STAR, SLASH, CARET, PERCENT,
    UNDERSCORE, DOT, DOT2, DOT3, DOT2EQ, COLON, COLON2, EQ, EQ2, FAT_ARROW, BANG, NEQ, MINUS,
    THIN_ARROW, LTEQ, GTEQ, PLUSEQ, MINUSEQ, PIPEEQ, AMPEQ, CARETEQ, SLASHEQ, STAREQ, PERCENTEQ,
    AMP2, PIPE2, SHL, SHR, SHLEQ, SHREQ, SELF_TYPE_KW, ABSTRACT_KW, AS_KW, BECOME_KW, BOX_KW,
    BREAK_KW, CONST_KW, CONTINUE_KW, CRATE_KW, DO_KW, ELSE_KW, ENUM_KW, EXTERN_KW, FALSE_KW,
    FINAL_KW, FN_KW, FOR_KW, IF_KW, IMPL_KW, IN_KW, LET_KW, LOOP_KW, MACRO_KW, MATCH_KW, MOD_KW,
    MOVE_KW, MUT_KW, OVERRIDE_KW, PRIV_KW, PUB_KW, REF_KW, RETURN_KW, SELF_KW, STATIC_KW, STRUCT_KW,
    SUPER_KW, TRAIT_KW, TRUE_KW, TYPE_KW, TYPEOF_KW, UNSAFE_KW, UNSIZED_KW, USE_KW, VIRTUAL_KW,
    WHERE_KW, WHILE_KW, YIELD_KW, ASM_KW, ASYNC_KW, ATT_SYNTAX_KW, AUTO_KW, AWAIT_KW, BIKESHED_KW,
    BUILTIN_KW, CFG_ATTR_KW, CFG_KW, CLOBBER_ABI_KW, DEFAULT_KW, DEREF_KW, DYN_KW, FORMAT_ARGS_KW,
    GEN_KW, GLOBAL_ASM_KW, INCLUDE_BYTES_KW, INLATEOUT_KW, INOUT_KW, IS_KW, LABEL_KW, LATEOUT_KW,
    MACRO_RULES_KW, MAY_UNWIND_KW, NAKED_ASM_KW, NOMEM_KW, NORETURN_KW, NOSTACK_KW, NULL_KW,
    OFFSET_OF_KW, OPTIONS_KW, OUT_KW, PATTERN_TYPE_KW, PRESERVES_FLAGS_KW, PURE_KW, RAW_KW,
    READONLY_KW, SAFE_KW, SYM_KW, TRY_KW, UNION_KW, YEET_KW, BYTE, BYTE_STRING, CHAR, C_STRING,
    FLOAT_NUMBER, INT_NUMBER, STRING, COMMENT, ERROR, FRONTMATTER, IDENT, INNER_DOC_COMMENT,
    LIFETIME_IDENT, NEWLINE, OUTER_DOC_COMMENT, SHEBANG, WHITESPACE, ABI, ARG_LIST, ARRAY_EXPR,
    ARRAY_TYPE, ASM_CLOBBER_ABI, ASM_CONST, ASM_DIR_SPEC, ASM_EXPR, ASM_LABEL, ASM_OPERAND_EXPR,
    ASM_OPERAND_NAMED, ASM_OPTION, ASM_OPTIONS, ASM_REG_OPERAND, ASM_REG_SPEC, ASM_SYM,
    ASSOC_ITEM_LIST, ASSOC_TYPE_ARG, ATTR, AWAIT_EXPR, BECOME_EXPR, BIN_EXPR, BLOCK_EXPR, BOX_PAT,
    BREAK_EXPR, CALL_EXPR, CAST_EXPR, CFG_ATOM, CFG_ATTR_META, CFG_COMPOSITE, CFG_META,
    CFG_PRED_EXPR, CFG_PRED_PAT, CLOSURE_EXPR, CONST, CONST_ARG, CONST_BLOCK_PAT, CONST_PARAM,
    CONTINUE_EXPR, DEREF_PAT, DOC_COMMENT, DYN_TRAIT_TYPE, ENUM, EXPR_STMT, EXTERN_BLOCK,
    EXTERN_CRATE, EXTERN_ITEM_LIST, FIELD_EXPR, FN, FN_PTR_TYPE, FORMAT_ARGS_ARG, FORMAT_ARGS_EXPR,
    FOR_BINDER, FOR_EXPR, FOR_TYPE, GENERIC_ARG_LIST, GENERIC_PARAM_LIST, IDENT_PAT, IF_EXPR, IMPL,
    IMPL_RESTRICTION, IMPL_TRAIT_TYPE, INCLUDE_BYTES_EXPR, INDEX_EXPR, INFER_TYPE, ITEM_LIST,
    KEY_VALUE_META, LABEL, LET_ELSE, LET_EXPR, LET_STMT, LIFETIME, LIFETIME_ARG, LIFETIME_PARAM,
    LITERAL, LITERAL_PAT, LOOP_EXPR, MACRO_CALL, MACRO_DEF, MACRO_EXPR, MACRO_ITEMS, MACRO_PAT,
    MACRO_RULES, MACRO_STMTS, MACRO_TYPE, MATCH_ARM, MATCH_ARM_LIST, MATCH_EXPR, MATCH_GUARD,
    METHOD_CALL_EXPR, MODULE, MUT_RESTRICTION, NAME, NAME_REF, NEVER_TYPE, NOT_NULL, OFFSET_OF_EXPR,
    OR_PAT, PARAM, PARAM_LIST, PARENTHESIZED_ARG_LIST, PAREN_EXPR, PAREN_PAT, PAREN_TYPE, PATH,
    PATH_EXPR, PATH_META, PATH_PAT, PATH_SEGMENT, PATH_TYPE, PATTERN_TYPE, PREFIX_EXPR, PTR_TYPE,
    RANGE_EXPR, RANGE_PAT, RECORD_EXPR, RECORD_EXPR_FIELD, RECORD_EXPR_FIELD_LIST, RECORD_FIELD,
    RECORD_FIELD_LIST, RECORD_PAT, RECORD_PAT_FIELD, RECORD_PAT_FIELD_LIST, REF_EXPR, REF_PAT,
    REF_TYPE, RENAME, REST_PAT, RETURN_EXPR, RETURN_TYPE_SYNTAX, RET_TYPE, SELF_PARAM, SLICE_PAT,
    SLICE_TYPE, SOURCE_FILE, STATIC, STMT_LIST, STRUCT, TOKEN_TREE, TOKEN_TREE_META, TRAIT,
    TRY_BLOCK_MODIFIER, TRY_EXPR, TUPLE_EXPR, TUPLE_FIELD, TUPLE_FIELD_LIST, TUPLE_PAT,
    TUPLE_STRUCT_PAT, TUPLE_TYPE, TYPE_ALIAS, TYPE_ANCHOR, TYPE_ARG, TYPE_BOUND, TYPE_BOUND_LIST,
    TYPE_PARAM, UNDERSCORE_EXPR, UNION, UNSAFE_META, USE, USE_BOUND_GENERIC_ARGS, USE_TREE,
    USE_TREE_LIST, VARIANT, VARIANT_LIST, VISIBILITY, VISIBILITY_INNER, WHERE_CLAUSE, WHERE_PRED,
    WHILE_EXPR, WILDCARD_PAT, YEET_EXPR, YIELD_EXPR,
}

use SyntaxKind::*;

impl SyntaxKind {
    /// Number of kinds (one past the largest value).
    pub const COUNT: usize = SyntaxKind::__LAST as usize;

    /// The kind with value `raw`, or `None` if out of range.
    pub fn from_raw(raw: u16) -> Option<SyntaxKind> {
        ALL.get(usize::from(raw)).copied()
    }

    /// rust-analyzer's name for this kind, such as `METHOD_CALL_EXPR`.
    pub fn name(self) -> &'static str {
        NAMES.get(self as usize).copied().unwrap_or("__LAST")
    }

    /// The kind named `name` (rust-analyzer's SCREAMING_CASE name).
    pub fn from_name(name: &str) -> Option<SyntaxKind> {
        NAMES.iter().position(|n| *n == name).map(|i| ALL[i])
    }

    /// Fixed text of punctuation and keyword tokens.
    pub fn text(self) -> Option<&'static str> {
        Some(match self {
            DOLLAR => "$",
            SEMICOLON => ";",
            COMMA => ",",
            L_PAREN => "(",
            R_PAREN => ")",
            L_CURLY => "{",
            R_CURLY => "}",
            L_BRACK => "[",
            R_BRACK => "]",
            L_ANGLE => "<",
            R_ANGLE => ">",
            AT => "@",
            POUND => "#",
            TILDE => "~",
            QUESTION => "?",
            AMP => "&",
            PIPE => "|",
            PLUS => "+",
            STAR => "*",
            SLASH => "/",
            CARET => "^",
            PERCENT => "%",
            UNDERSCORE => "_",
            DOT => ".",
            DOT2 => "..",
            DOT3 => "...",
            DOT2EQ => "..=",
            COLON => ":",
            COLON2 => "::",
            EQ => "=",
            EQ2 => "==",
            FAT_ARROW => "=>",
            BANG => "!",
            NEQ => "!=",
            MINUS => "-",
            THIN_ARROW => "->",
            LTEQ => "<=",
            GTEQ => ">=",
            PLUSEQ => "+=",
            MINUSEQ => "-=",
            PIPEEQ => "|=",
            AMPEQ => "&=",
            CARETEQ => "^=",
            SLASHEQ => "/=",
            STAREQ => "*=",
            PERCENTEQ => "%=",
            AMP2 => "&&",
            PIPE2 => "||",
            SHL => "<<",
            SHR => ">>",
            SHLEQ => "<<=",
            SHREQ => ">>=",
            SELF_TYPE_KW => "Self",
            ABSTRACT_KW => "abstract",
            AS_KW => "as",
            BECOME_KW => "become",
            BOX_KW => "box",
            BREAK_KW => "break",
            CONST_KW => "const",
            CONTINUE_KW => "continue",
            CRATE_KW => "crate",
            DO_KW => "do",
            ELSE_KW => "else",
            ENUM_KW => "enum",
            EXTERN_KW => "extern",
            FALSE_KW => "false",
            FINAL_KW => "final",
            FN_KW => "fn",
            FOR_KW => "for",
            IF_KW => "if",
            IMPL_KW => "impl",
            IN_KW => "in",
            LET_KW => "let",
            LOOP_KW => "loop",
            MACRO_KW => "macro",
            MATCH_KW => "match",
            MOD_KW => "mod",
            MOVE_KW => "move",
            MUT_KW => "mut",
            OVERRIDE_KW => "override",
            PRIV_KW => "priv",
            PUB_KW => "pub",
            REF_KW => "ref",
            RETURN_KW => "return",
            SELF_KW => "self",
            STATIC_KW => "static",
            STRUCT_KW => "struct",
            SUPER_KW => "super",
            TRAIT_KW => "trait",
            TRUE_KW => "true",
            TYPE_KW => "type",
            TYPEOF_KW => "typeof",
            UNSAFE_KW => "unsafe",
            UNSIZED_KW => "unsized",
            USE_KW => "use",
            VIRTUAL_KW => "virtual",
            WHERE_KW => "where",
            WHILE_KW => "while",
            YIELD_KW => "yield",
            ASM_KW => "asm",
            ASYNC_KW => "async",
            ATT_SYNTAX_KW => "att_syntax",
            AUTO_KW => "auto",
            AWAIT_KW => "await",
            BIKESHED_KW => "bikeshed",
            BUILTIN_KW => "builtin",
            CFG_ATTR_KW => "cfg_attr",
            CFG_KW => "cfg",
            CLOBBER_ABI_KW => "clobber_abi",
            DEFAULT_KW => "default",
            DEREF_KW => "deref",
            DYN_KW => "dyn",
            FORMAT_ARGS_KW => "format_args",
            GEN_KW => "gen",
            GLOBAL_ASM_KW => "global_asm",
            INCLUDE_BYTES_KW => "include_bytes",
            INLATEOUT_KW => "inlateout",
            INOUT_KW => "inout",
            IS_KW => "is",
            LABEL_KW => "label",
            LATEOUT_KW => "lateout",
            MACRO_RULES_KW => "macro_rules",
            MAY_UNWIND_KW => "may_unwind",
            NAKED_ASM_KW => "naked_asm",
            NOMEM_KW => "nomem",
            NORETURN_KW => "noreturn",
            NOSTACK_KW => "nostack",
            NULL_KW => "null",
            OFFSET_OF_KW => "offset_of",
            OPTIONS_KW => "options",
            OUT_KW => "out",
            PATTERN_TYPE_KW => "pattern_type",
            PRESERVES_FLAGS_KW => "preserves_flags",
            PURE_KW => "pure",
            RAW_KW => "raw",
            READONLY_KW => "readonly",
            SAFE_KW => "safe",
            SYM_KW => "sym",
            TRY_KW => "try",
            UNION_KW => "union",
            YEET_KW => "yeet",
            _ => return None,
        })
    }

    /// Whitespace and plain comments. Doc comments are not trivia: the grammar parses them.
    #[inline]
    pub fn is_trivia(self) -> bool {
        matches!(self, WHITESPACE | COMMENT)
    }

    /// Token kinds come first in the table; everything from `ABI` on is a node kind.
    #[inline]
    pub fn is_token(self) -> bool {
        (self as u16) < (ABI as u16)
    }

    /// Identifier or any keyword.
    #[inline]
    pub fn is_any_identifier(self) -> bool {
        self == IDENT || self.is_keyword(Edition::LATEST)
    }

    /// Strict or contextual keyword in `edition`.
    pub fn is_keyword(self, edition: Edition) -> bool {
        self.is_strict_keyword(edition) || self.is_contextual_keyword(edition)
    }

    /// Keywords that are always reserved in `edition`.
    pub fn is_strict_keyword(self, edition: Edition) -> bool {
        match self {
            SELF_TYPE_KW | ABSTRACT_KW | AS_KW | BECOME_KW | BOX_KW | BREAK_KW | CONST_KW
            | CONTINUE_KW | CRATE_KW | DO_KW | ELSE_KW | ENUM_KW | EXTERN_KW | FALSE_KW
            | FINAL_KW | FN_KW | FOR_KW | IF_KW | IMPL_KW | IN_KW | LET_KW | LOOP_KW | MACRO_KW
            | MATCH_KW | MOD_KW | MOVE_KW | MUT_KW | OVERRIDE_KW | PRIV_KW | PUB_KW | REF_KW
            | RETURN_KW | SELF_KW | STATIC_KW | STRUCT_KW | SUPER_KW | TRAIT_KW | TRUE_KW
            | TYPE_KW | TYPEOF_KW | UNSAFE_KW | UNSIZED_KW | USE_KW | VIRTUAL_KW | WHERE_KW
            | WHILE_KW | YIELD_KW => true,
            ASYNC_KW => edition >= Edition::E2018,
            AWAIT_KW => edition >= Edition::E2018,
            DYN_KW => edition >= Edition::E2018,
            GEN_KW => edition >= Edition::E2024,
            TRY_KW => edition >= Edition::E2018,
            _ => false,
        }
    }

    /// Keywords that are only keywords in some positions (`union`, `auto`, `macro_rules`, ...).
    pub fn is_contextual_keyword(self, edition: Edition) -> bool {
        match self {
            ASM_KW | ATT_SYNTAX_KW | AUTO_KW | BIKESHED_KW | BUILTIN_KW | CFG_KW | CFG_ATTR_KW
            | CLOBBER_ABI_KW | DEFAULT_KW | DEREF_KW | FORMAT_ARGS_KW | GLOBAL_ASM_KW
            | INCLUDE_BYTES_KW | INLATEOUT_KW | INOUT_KW | IS_KW | LABEL_KW | LATEOUT_KW
            | MACRO_RULES_KW | MAY_UNWIND_KW | NAKED_ASM_KW | NOMEM_KW | NORETURN_KW
            | NOSTACK_KW | NULL_KW | OFFSET_OF_KW | OPTIONS_KW | OUT_KW | PATTERN_TYPE_KW
            | PRESERVES_FLAGS_KW | PURE_KW | RAW_KW | READONLY_KW | SAFE_KW | SYM_KW | UNION_KW
            | YEET_KW => true,
            DYN_KW => edition < Edition::E2018,
            _ => false,
        }
    }

    /// Punctuation, including the glued forms (`::`, `>>=`, ...).
    pub fn is_punct(self) -> bool {
        matches!(
            self,
            DOLLAR
                | SEMICOLON
                | COMMA
                | L_PAREN
                | R_PAREN
                | L_CURLY
                | R_CURLY
                | L_BRACK
                | R_BRACK
                | L_ANGLE
                | R_ANGLE
                | AT
                | POUND
                | TILDE
                | QUESTION
                | AMP
                | PIPE
                | PLUS
                | STAR
                | SLASH
                | CARET
                | PERCENT
                | UNDERSCORE
                | DOT
                | DOT2
                | DOT3
                | DOT2EQ
                | COLON
                | COLON2
                | EQ
                | EQ2
                | FAT_ARROW
                | BANG
                | NEQ
                | MINUS
                | THIN_ARROW
                | LTEQ
                | GTEQ
                | PLUSEQ
                | MINUSEQ
                | PIPEEQ
                | AMPEQ
                | CARETEQ
                | SLASHEQ
                | STAREQ
                | PERCENTEQ
                | AMP2
                | PIPE2
                | SHL
                | SHR
                | SHLEQ
                | SHREQ
        )
    }

    /// Literal tokens.
    pub fn is_literal(self) -> bool {
        matches!(
            self,
            BYTE | BYTE_STRING | CHAR | C_STRING | FLOAT_NUMBER | INT_NUMBER | STRING
        )
    }

    /// The strict keyword spelled `ident` in `edition`.
    pub fn from_keyword(ident: &str, edition: Edition) -> Option<SyntaxKind> {
        let kw = match ident {
            "Self" => SELF_TYPE_KW,
            "abstract" => ABSTRACT_KW,
            "as" => AS_KW,
            "become" => BECOME_KW,
            "box" => BOX_KW,
            "break" => BREAK_KW,
            "const" => CONST_KW,
            "continue" => CONTINUE_KW,
            "crate" => CRATE_KW,
            "do" => DO_KW,
            "else" => ELSE_KW,
            "enum" => ENUM_KW,
            "extern" => EXTERN_KW,
            "false" => FALSE_KW,
            "final" => FINAL_KW,
            "fn" => FN_KW,
            "for" => FOR_KW,
            "if" => IF_KW,
            "impl" => IMPL_KW,
            "in" => IN_KW,
            "let" => LET_KW,
            "loop" => LOOP_KW,
            "macro" => MACRO_KW,
            "match" => MATCH_KW,
            "mod" => MOD_KW,
            "move" => MOVE_KW,
            "mut" => MUT_KW,
            "override" => OVERRIDE_KW,
            "priv" => PRIV_KW,
            "pub" => PUB_KW,
            "ref" => REF_KW,
            "return" => RETURN_KW,
            "self" => SELF_KW,
            "static" => STATIC_KW,
            "struct" => STRUCT_KW,
            "super" => SUPER_KW,
            "trait" => TRAIT_KW,
            "true" => TRUE_KW,
            "type" => TYPE_KW,
            "typeof" => TYPEOF_KW,
            "unsafe" => UNSAFE_KW,
            "unsized" => UNSIZED_KW,
            "use" => USE_KW,
            "virtual" => VIRTUAL_KW,
            "where" => WHERE_KW,
            "while" => WHILE_KW,
            "yield" => YIELD_KW,
            "async" if edition >= Edition::E2018 => ASYNC_KW,
            "await" if edition >= Edition::E2018 => AWAIT_KW,
            "dyn" if edition >= Edition::E2018 => DYN_KW,
            "gen" if edition >= Edition::E2024 => GEN_KW,
            "try" if edition >= Edition::E2018 => TRY_KW,
            _ => return None,
        };
        Some(kw)
    }

    /// The contextual keyword spelled `ident` in `edition`.
    pub fn from_contextual_keyword(ident: &str, edition: Edition) -> Option<SyntaxKind> {
        let kw = match ident {
            "asm" => ASM_KW,
            "att_syntax" => ATT_SYNTAX_KW,
            "auto" => AUTO_KW,
            "bikeshed" => BIKESHED_KW,
            "builtin" => BUILTIN_KW,
            "cfg" => CFG_KW,
            "cfg_attr" => CFG_ATTR_KW,
            "clobber_abi" => CLOBBER_ABI_KW,
            "default" => DEFAULT_KW,
            "deref" => DEREF_KW,
            "dyn" if edition < Edition::E2018 => DYN_KW,
            "format_args" => FORMAT_ARGS_KW,
            "global_asm" => GLOBAL_ASM_KW,
            "include_bytes" => INCLUDE_BYTES_KW,
            "inlateout" => INLATEOUT_KW,
            "inout" => INOUT_KW,
            "is" => IS_KW,
            "label" => LABEL_KW,
            "lateout" => LATEOUT_KW,
            "macro_rules" => MACRO_RULES_KW,
            "may_unwind" => MAY_UNWIND_KW,
            "naked_asm" => NAKED_ASM_KW,
            "nomem" => NOMEM_KW,
            "noreturn" => NORETURN_KW,
            "nostack" => NOSTACK_KW,
            "null" => NULL_KW,
            "offset_of" => OFFSET_OF_KW,
            "options" => OPTIONS_KW,
            "out" => OUT_KW,
            "pattern_type" => PATTERN_TYPE_KW,
            "preserves_flags" => PRESERVES_FLAGS_KW,
            "pure" => PURE_KW,
            "raw" => RAW_KW,
            "readonly" => READONLY_KW,
            "safe" => SAFE_KW,
            "sym" => SYM_KW,
            "union" => UNION_KW,
            "yeet" => YEET_KW,
            _ => return None,
        };
        Some(kw)
    }

    /// Any keyword, regardless of edition or position (used for `k#kw`).
    pub fn from_any_keyword(ident: &str) -> Option<SyntaxKind> {
        let kw = match ident {
            "Self" => SELF_TYPE_KW,
            "abstract" => ABSTRACT_KW,
            "as" => AS_KW,
            "become" => BECOME_KW,
            "box" => BOX_KW,
            "break" => BREAK_KW,
            "const" => CONST_KW,
            "continue" => CONTINUE_KW,
            "crate" => CRATE_KW,
            "do" => DO_KW,
            "else" => ELSE_KW,
            "enum" => ENUM_KW,
            "extern" => EXTERN_KW,
            "false" => FALSE_KW,
            "final" => FINAL_KW,
            "fn" => FN_KW,
            "for" => FOR_KW,
            "if" => IF_KW,
            "impl" => IMPL_KW,
            "in" => IN_KW,
            "let" => LET_KW,
            "loop" => LOOP_KW,
            "macro" => MACRO_KW,
            "match" => MATCH_KW,
            "mod" => MOD_KW,
            "move" => MOVE_KW,
            "mut" => MUT_KW,
            "override" => OVERRIDE_KW,
            "priv" => PRIV_KW,
            "pub" => PUB_KW,
            "ref" => REF_KW,
            "return" => RETURN_KW,
            "self" => SELF_KW,
            "static" => STATIC_KW,
            "struct" => STRUCT_KW,
            "super" => SUPER_KW,
            "trait" => TRAIT_KW,
            "true" => TRUE_KW,
            "type" => TYPE_KW,
            "typeof" => TYPEOF_KW,
            "unsafe" => UNSAFE_KW,
            "unsized" => UNSIZED_KW,
            "use" => USE_KW,
            "virtual" => VIRTUAL_KW,
            "where" => WHERE_KW,
            "while" => WHILE_KW,
            "yield" => YIELD_KW,
            "async" => ASYNC_KW,
            "await" => AWAIT_KW,
            "dyn" => DYN_KW,
            "gen" => GEN_KW,
            "try" => TRY_KW,
            "asm" => ASM_KW,
            "att_syntax" => ATT_SYNTAX_KW,
            "auto" => AUTO_KW,
            "bikeshed" => BIKESHED_KW,
            "builtin" => BUILTIN_KW,
            "cfg" => CFG_KW,
            "cfg_attr" => CFG_ATTR_KW,
            "clobber_abi" => CLOBBER_ABI_KW,
            "default" => DEFAULT_KW,
            "deref" => DEREF_KW,
            "format_args" => FORMAT_ARGS_KW,
            "global_asm" => GLOBAL_ASM_KW,
            "include_bytes" => INCLUDE_BYTES_KW,
            "inlateout" => INLATEOUT_KW,
            "inout" => INOUT_KW,
            "is" => IS_KW,
            "label" => LABEL_KW,
            "lateout" => LATEOUT_KW,
            "macro_rules" => MACRO_RULES_KW,
            "may_unwind" => MAY_UNWIND_KW,
            "naked_asm" => NAKED_ASM_KW,
            "nomem" => NOMEM_KW,
            "noreturn" => NORETURN_KW,
            "nostack" => NOSTACK_KW,
            "null" => NULL_KW,
            "offset_of" => OFFSET_OF_KW,
            "options" => OPTIONS_KW,
            "out" => OUT_KW,
            "pattern_type" => PATTERN_TYPE_KW,
            "preserves_flags" => PRESERVES_FLAGS_KW,
            "pure" => PURE_KW,
            "raw" => RAW_KW,
            "readonly" => READONLY_KW,
            "safe" => SAFE_KW,
            "sym" => SYM_KW,
            "union" => UNION_KW,
            "yeet" => YEET_KW,
            _ => return None,
        };
        Some(kw)
    }
}

impl std::fmt::Debug for SyntaxKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

/// `T![...]`: the kind of a punctuation or keyword token, as in rust-analyzer.
macro_rules! T {
    [$] => { $crate::syntax::SyntaxKind::DOLLAR };
    [;] => { $crate::syntax::SyntaxKind::SEMICOLON };
    [,] => { $crate::syntax::SyntaxKind::COMMA };
    ['('] => { $crate::syntax::SyntaxKind::L_PAREN };
    [')'] => { $crate::syntax::SyntaxKind::R_PAREN };
    ['{'] => { $crate::syntax::SyntaxKind::L_CURLY };
    ['}'] => { $crate::syntax::SyntaxKind::R_CURLY };
    ['['] => { $crate::syntax::SyntaxKind::L_BRACK };
    [']'] => { $crate::syntax::SyntaxKind::R_BRACK };
    [<] => { $crate::syntax::SyntaxKind::L_ANGLE };
    [>] => { $crate::syntax::SyntaxKind::R_ANGLE };
    [@] => { $crate::syntax::SyntaxKind::AT };
    [#] => { $crate::syntax::SyntaxKind::POUND };
    [~] => { $crate::syntax::SyntaxKind::TILDE };
    [?] => { $crate::syntax::SyntaxKind::QUESTION };
    [&] => { $crate::syntax::SyntaxKind::AMP };
    [|] => { $crate::syntax::SyntaxKind::PIPE };
    [+] => { $crate::syntax::SyntaxKind::PLUS };
    [*] => { $crate::syntax::SyntaxKind::STAR };
    [/] => { $crate::syntax::SyntaxKind::SLASH };
    [^] => { $crate::syntax::SyntaxKind::CARET };
    [%] => { $crate::syntax::SyntaxKind::PERCENT };
    [_] => { $crate::syntax::SyntaxKind::UNDERSCORE };
    [.] => { $crate::syntax::SyntaxKind::DOT };
    [..] => { $crate::syntax::SyntaxKind::DOT2 };
    [...] => { $crate::syntax::SyntaxKind::DOT3 };
    [..=] => { $crate::syntax::SyntaxKind::DOT2EQ };
    [:] => { $crate::syntax::SyntaxKind::COLON };
    [::] => { $crate::syntax::SyntaxKind::COLON2 };
    [=] => { $crate::syntax::SyntaxKind::EQ };
    [==] => { $crate::syntax::SyntaxKind::EQ2 };
    [=>] => { $crate::syntax::SyntaxKind::FAT_ARROW };
    [!] => { $crate::syntax::SyntaxKind::BANG };
    [!=] => { $crate::syntax::SyntaxKind::NEQ };
    [-] => { $crate::syntax::SyntaxKind::MINUS };
    [->] => { $crate::syntax::SyntaxKind::THIN_ARROW };
    [<=] => { $crate::syntax::SyntaxKind::LTEQ };
    [>=] => { $crate::syntax::SyntaxKind::GTEQ };
    [+=] => { $crate::syntax::SyntaxKind::PLUSEQ };
    [-=] => { $crate::syntax::SyntaxKind::MINUSEQ };
    [|=] => { $crate::syntax::SyntaxKind::PIPEEQ };
    [&=] => { $crate::syntax::SyntaxKind::AMPEQ };
    [^=] => { $crate::syntax::SyntaxKind::CARETEQ };
    [/=] => { $crate::syntax::SyntaxKind::SLASHEQ };
    [*=] => { $crate::syntax::SyntaxKind::STAREQ };
    [%=] => { $crate::syntax::SyntaxKind::PERCENTEQ };
    [&&] => { $crate::syntax::SyntaxKind::AMP2 };
    [||] => { $crate::syntax::SyntaxKind::PIPE2 };
    [<<] => { $crate::syntax::SyntaxKind::SHL };
    [>>] => { $crate::syntax::SyntaxKind::SHR };
    [<<=] => { $crate::syntax::SyntaxKind::SHLEQ };
    [>>=] => { $crate::syntax::SyntaxKind::SHREQ };
    [Self] => { $crate::syntax::SyntaxKind::SELF_TYPE_KW };
    [abstract] => { $crate::syntax::SyntaxKind::ABSTRACT_KW };
    [as] => { $crate::syntax::SyntaxKind::AS_KW };
    [become] => { $crate::syntax::SyntaxKind::BECOME_KW };
    [box] => { $crate::syntax::SyntaxKind::BOX_KW };
    [break] => { $crate::syntax::SyntaxKind::BREAK_KW };
    [const] => { $crate::syntax::SyntaxKind::CONST_KW };
    [continue] => { $crate::syntax::SyntaxKind::CONTINUE_KW };
    [crate] => { $crate::syntax::SyntaxKind::CRATE_KW };
    [do] => { $crate::syntax::SyntaxKind::DO_KW };
    [else] => { $crate::syntax::SyntaxKind::ELSE_KW };
    [enum] => { $crate::syntax::SyntaxKind::ENUM_KW };
    [extern] => { $crate::syntax::SyntaxKind::EXTERN_KW };
    [false] => { $crate::syntax::SyntaxKind::FALSE_KW };
    [final] => { $crate::syntax::SyntaxKind::FINAL_KW };
    [fn] => { $crate::syntax::SyntaxKind::FN_KW };
    [for] => { $crate::syntax::SyntaxKind::FOR_KW };
    [if] => { $crate::syntax::SyntaxKind::IF_KW };
    [impl] => { $crate::syntax::SyntaxKind::IMPL_KW };
    [in] => { $crate::syntax::SyntaxKind::IN_KW };
    [let] => { $crate::syntax::SyntaxKind::LET_KW };
    [loop] => { $crate::syntax::SyntaxKind::LOOP_KW };
    [macro] => { $crate::syntax::SyntaxKind::MACRO_KW };
    [match] => { $crate::syntax::SyntaxKind::MATCH_KW };
    [mod] => { $crate::syntax::SyntaxKind::MOD_KW };
    [move] => { $crate::syntax::SyntaxKind::MOVE_KW };
    [mut] => { $crate::syntax::SyntaxKind::MUT_KW };
    [override] => { $crate::syntax::SyntaxKind::OVERRIDE_KW };
    [priv] => { $crate::syntax::SyntaxKind::PRIV_KW };
    [pub] => { $crate::syntax::SyntaxKind::PUB_KW };
    [ref] => { $crate::syntax::SyntaxKind::REF_KW };
    [return] => { $crate::syntax::SyntaxKind::RETURN_KW };
    [self] => { $crate::syntax::SyntaxKind::SELF_KW };
    [static] => { $crate::syntax::SyntaxKind::STATIC_KW };
    [struct] => { $crate::syntax::SyntaxKind::STRUCT_KW };
    [super] => { $crate::syntax::SyntaxKind::SUPER_KW };
    [trait] => { $crate::syntax::SyntaxKind::TRAIT_KW };
    [true] => { $crate::syntax::SyntaxKind::TRUE_KW };
    [type] => { $crate::syntax::SyntaxKind::TYPE_KW };
    [typeof] => { $crate::syntax::SyntaxKind::TYPEOF_KW };
    [unsafe] => { $crate::syntax::SyntaxKind::UNSAFE_KW };
    [unsized] => { $crate::syntax::SyntaxKind::UNSIZED_KW };
    [use] => { $crate::syntax::SyntaxKind::USE_KW };
    [virtual] => { $crate::syntax::SyntaxKind::VIRTUAL_KW };
    [where] => { $crate::syntax::SyntaxKind::WHERE_KW };
    [while] => { $crate::syntax::SyntaxKind::WHILE_KW };
    [yield] => { $crate::syntax::SyntaxKind::YIELD_KW };
    [asm] => { $crate::syntax::SyntaxKind::ASM_KW };
    [att_syntax] => { $crate::syntax::SyntaxKind::ATT_SYNTAX_KW };
    [auto] => { $crate::syntax::SyntaxKind::AUTO_KW };
    [bikeshed] => { $crate::syntax::SyntaxKind::BIKESHED_KW };
    [builtin] => { $crate::syntax::SyntaxKind::BUILTIN_KW };
    [cfg] => { $crate::syntax::SyntaxKind::CFG_KW };
    [cfg_attr] => { $crate::syntax::SyntaxKind::CFG_ATTR_KW };
    [clobber_abi] => { $crate::syntax::SyntaxKind::CLOBBER_ABI_KW };
    [default] => { $crate::syntax::SyntaxKind::DEFAULT_KW };
    [deref] => { $crate::syntax::SyntaxKind::DEREF_KW };
    [dyn] => { $crate::syntax::SyntaxKind::DYN_KW };
    [format_args] => { $crate::syntax::SyntaxKind::FORMAT_ARGS_KW };
    [global_asm] => { $crate::syntax::SyntaxKind::GLOBAL_ASM_KW };
    [include_bytes] => { $crate::syntax::SyntaxKind::INCLUDE_BYTES_KW };
    [inlateout] => { $crate::syntax::SyntaxKind::INLATEOUT_KW };
    [inout] => { $crate::syntax::SyntaxKind::INOUT_KW };
    [is] => { $crate::syntax::SyntaxKind::IS_KW };
    [label] => { $crate::syntax::SyntaxKind::LABEL_KW };
    [lateout] => { $crate::syntax::SyntaxKind::LATEOUT_KW };
    [macro_rules] => { $crate::syntax::SyntaxKind::MACRO_RULES_KW };
    [may_unwind] => { $crate::syntax::SyntaxKind::MAY_UNWIND_KW };
    [naked_asm] => { $crate::syntax::SyntaxKind::NAKED_ASM_KW };
    [nomem] => { $crate::syntax::SyntaxKind::NOMEM_KW };
    [noreturn] => { $crate::syntax::SyntaxKind::NORETURN_KW };
    [nostack] => { $crate::syntax::SyntaxKind::NOSTACK_KW };
    [null] => { $crate::syntax::SyntaxKind::NULL_KW };
    [offset_of] => { $crate::syntax::SyntaxKind::OFFSET_OF_KW };
    [options] => { $crate::syntax::SyntaxKind::OPTIONS_KW };
    [out] => { $crate::syntax::SyntaxKind::OUT_KW };
    [pattern_type] => { $crate::syntax::SyntaxKind::PATTERN_TYPE_KW };
    [preserves_flags] => { $crate::syntax::SyntaxKind::PRESERVES_FLAGS_KW };
    [pure] => { $crate::syntax::SyntaxKind::PURE_KW };
    [raw] => { $crate::syntax::SyntaxKind::RAW_KW };
    [readonly] => { $crate::syntax::SyntaxKind::READONLY_KW };
    [safe] => { $crate::syntax::SyntaxKind::SAFE_KW };
    [sym] => { $crate::syntax::SyntaxKind::SYM_KW };
    [union] => { $crate::syntax::SyntaxKind::UNION_KW };
    [yeet] => { $crate::syntax::SyntaxKind::YEET_KW };
    [async] => { $crate::syntax::SyntaxKind::ASYNC_KW };
    [await] => { $crate::syntax::SyntaxKind::AWAIT_KW };
    [gen] => { $crate::syntax::SyntaxKind::GEN_KW };
    [try] => { $crate::syntax::SyntaxKind::TRY_KW };
    [lifetime_ident] => { $crate::syntax::SyntaxKind::LIFETIME_IDENT };
    [int_number] => { $crate::syntax::SyntaxKind::INT_NUMBER };
    [ident] => { $crate::syntax::SyntaxKind::IDENT };
    [string] => { $crate::syntax::SyntaxKind::STRING };
    [shebang] => { $crate::syntax::SyntaxKind::SHEBANG };
    [frontmatter] => { $crate::syntax::SyntaxKind::FRONTMATTER };
    [inner_doc_comment] => { $crate::syntax::SyntaxKind::INNER_DOC_COMMENT };
    [outer_doc_comment] => { $crate::syntax::SyntaxKind::OUTER_DOC_COMMENT };
}
pub(crate) use T;
