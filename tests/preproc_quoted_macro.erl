-module(preproc_quoted_macro).
-export([test/0]).

%% EXPECT: {1,1,2}

-define('M', 1).
-define('N'(X), X + 1).
-define('\x50', 3).

test() ->
    %% BEAM looks up the atom value, not its source spelling.
    Expanded = {?M, ?'M', ?N(1)},
    {1, 1, 2} = Expanded,
    {2, 3} = {?'N'(1), ?P},
    io:format("~w~n", [Expanded]),
    ok.
