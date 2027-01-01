use super::{
    find_cursor_target, find_local_call_spans, find_variable_highlights_in_clause, parse_module,
    CursorTarget,
};
use tower_lsp::lsp_types::DocumentHighlightKind;

// Editor requests for a generated frame decoder must reach both the binding
// at the list-pattern tail and the final call through a right-associated chain.
#[test]
fn editor_requests_walk_long_pattern_and_operator_chain_on_server_thread() {
    let width = 4096;
    let padding = std::iter::repeat_n("0", width - 1)
        .collect::<Vec<_>>()
        .join(", ");
    let pieces = "[Tag] ++ ".repeat(width);
    let source = format!(
        "-module(frame_decoder).\n-export([decode/1]).\n\
         decode([Tag, {padding} | Payload]) -> {pieces}keep(Payload).\n\
         keep(Bytes) -> Bytes.\n"
    );
    let binding = source.find("Payload]").unwrap();
    let read = source.find("Payload).").unwrap();
    let call = source.find("keep(Payload)").unwrap();
    std::thread::Builder::new()
        .stack_size(2 * 1024 * 1024)
        .spawn(move || {
            let (module, combined) = parse_module(&source);
            let clause = &module.functions[0].clauses[0];
            let highlights: Vec<_> =
                find_variable_highlights_in_clause(clause, &combined, "Payload")
                    .into_iter()
                    .map(|(span, kind)| (span.start, kind))
                    .collect();
            assert_eq!(
                highlights,
                [
                    (binding, DocumentHighlightKind::WRITE),
                    (read, DocumentHighlightKind::READ),
                ]
            );
            for offset in [binding, read] {
                assert!(matches!(find_cursor_target(&module, offset, &combined),
                    Some(CursorTarget::Variable { name }) if name == "Payload"));
            }
            let calls = find_local_call_spans(&module, &combined, "keep", 1);
            assert_eq!(calls.len(), 1);
            assert_eq!(
                (calls[0].start, calls[0].end),
                (call, call + "keep(Payload)".len())
            );
        })
        .unwrap()
        .join()
        .unwrap();
}
