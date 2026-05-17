use super::source::{SourceText, TextSpan};
use super::tree::{GreenElement, GreenNode, GreenToken};

pub(crate) fn direct_child_nodes(node: &GreenNode) -> impl Iterator<Item = &GreenNode> {
    node.children().iter().filter_map(|element| match element {
        GreenElement::Node(node) => Some(node.as_ref()),
        GreenElement::Token(_) => None,
    })
}

pub(crate) fn first_direct_significant_token(node: &GreenNode) -> Option<&GreenToken> {
    node.children().iter().find_map(|element| match element {
        GreenElement::Token(token) if !token.kind.is_trivia() => Some(token),
        _ => None,
    })
}

pub(crate) fn direct_significant_tokens(node: &GreenNode) -> impl Iterator<Item = &GreenToken> {
    node.children().iter().filter_map(|element| match element {
        GreenElement::Token(token) if !token.kind.is_trivia() => Some(token),
        _ => None,
    })
}

pub(crate) fn token_text(source: &SourceText, token: &GreenToken) -> Option<String> {
    source.text_for_span(token.span).map(str::to_string)
}

pub(crate) fn token_span(node: &GreenNode) -> TextSpan {
    first_direct_significant_token(node)
        .map(|token| token.span)
        .unwrap_or_else(|| node.span())
}
