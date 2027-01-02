use nera_syntax::{ast::Pattern, parser::Parser};

// OTP's grammar gives a pattern any run of signs but a binary segment one,
// and erl_lint refuses a sign on anything that is not a number.
#[test]
fn signs_apply_to_numbers_only() {
    for accepted in [
        "- -1",
        "-(2)",
        "+ - +3",
        "-(-9223372036854775808)",
        "<<-(2):8>>",
        "<<(- -2):8>>",
    ] {
        for form in [
            format!("f({accepted}) -> ok."),
            format!("f(X) -> {accepted} = X."),
        ] {
            let result = Parser::new(&format!("-module(m). {form}")).parse_module();
            assert!(result.errors.is_empty(), "{form}: {:?}", result.errors);
        }
    }
    for refused in [
        "-a", "- -a", "-(a)", "-(X)", "-({1})", "-", "<<- -1>>", "<<+ -1>>", "<<-(a)>>",
    ] {
        let form = format!("f({refused}) -> ok.");
        let result = Parser::new(&format!("-module(m). {form}")).parse_module();
        assert_eq!(result.errors.len(), 1, "{form}: {:?}", result.errors);
    }
}

#[test]
fn signs_negating_the_smallest_integer_promote_it() {
    let result =
        Parser::new("-module(m). f(- -9223372036854775808, -(9223372036854775808)) -> ok.")
            .parse_module();
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    assert!(matches!(
        result.module.functions[0].clauses[0].patterns.as_slice(),
        [Pattern::BigInteger(big, _), Pattern::Integer(i64::MIN, _)]
            if big == "9223372036854775808"
    ));
}
