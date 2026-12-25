%% The gen_tcp calls that need more than one native step. listen, accept/1,
%% connect, send, recv and close stay native.
-module(gen_tcp).
-export([accept/2]).

%% accept/2 runs accept/1 in a helper that hands the connection to the
%% caller, so the same code serves every backend. A helper killed after it
%% accepted but before it handed the socket over drops that one connection.
accept(Listen, infinity) ->
    gen_tcp:accept(Listen);
accept(Listen, Timeout) when is_integer(Timeout), Timeout >= 0 ->
    Parent = self(),
    Ref = make_ref(),
    Helper = spawn_link(fun() ->
        Result = case gen_tcp:accept(Listen) of
            {ok, Socket} = Accepted ->
                case gen_tcp:controlling_process(Socket, Parent) of
                    ok -> Accepted;
                    {error, _} = Error -> gen_tcp:close(Socket), Error
                end;
            Other -> Other
        end,
        Parent ! {Ref, Result}
    end),
    receive
        {Ref, Result} ->
            unlink(Helper),
            Result
    after Timeout ->
        unlink(Helper),
        exit(Helper, kill),
        receive
            {Ref, {ok, Late}} -> gen_tcp:close(Late), {error, timeout};
            {Ref, Other} -> Other
        after 0 ->
            {error, timeout}
        end
    end;
accept(_Listen, _Timeout) ->
    erlang:error(badarg).
