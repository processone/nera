-module(proper_opaque_session).
-export([open/1, pending/0]).
-export_type([session/0, pending_session/0]).

-opaque session() :: {session, pos_integer(), binary()}.
-opaque pending_session() :: {pending, pos_integer()}.

-spec open(Payload) -> session() when Payload :: binary().
open(Payload) -> {session, 999, Payload}.

pending() -> {pending, 999}.
