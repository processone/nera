-module(proper_opaque_session).
-export([open/1, payload/2, deferred_open/0, pending/0, resume/0, resume_from_byte/1]).
-export_type([session/0, pending_session/0, resumed_session/0]).

-opaque session() :: {session, pos_integer(), binary()}.
-opaque pending_session() :: {pending, pos_integer()}.
-opaque resumed_session() :: {resumed, pos_integer()}.

-spec open(Payload) -> session() when Payload :: binary().
open(Payload) -> {session, 999, Payload}.

-spec payload(<<_:8>>, Session) -> binary() when Session :: session().
payload(<<_>>, {session, _, Payload}) -> Payload.

-spec deferred_open() -> fun((...) -> session()).
deferred_open() -> fun(Payload) -> open(Payload) end.

pending() -> {pending, 999}.

-spec resume() -> resumed_session().
resume() -> {resumed, 999}.

-spec resume_from_byte(<<_:8>>) -> Session when Session :: resumed_session().
resume_from_byte(<<Revision>>) -> {resumed, Revision + 1}.
