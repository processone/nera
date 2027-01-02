%% Project-owned subset of file: open files, path operations, file info,
%% consult and sendfile. read_file/1, write_file/2, list_dir/1 and get_cwd/0
%% are native entries of the BIF table, not exported here; ffi/native_exports.rs
%% lists them again so that apply/3, external funs and function_exported/3 find
%% them. The Erlang code here is the same on every backend;
%% the system calls live in the nera_file primitives (ffi/file_ops.rs). No OTP
%% implementation is vendored.
-module(file).
-export([open/2, close/1, read/2, write/2, position/2, pread/2, pread/3,
         pwrite/2, pwrite/3, read_line/1, sync/1, datasync/1, truncate/1,
         delete/1, rename/2, make_dir/1, del_dir/1, make_symlink/2,
         read_link/1, read_link_info/1, read_link_info/2,
         read_file_info/1, read_file_info/2, write_file_info/2, write_file_info/3,
         change_mode/2, change_owner/2, change_owner/3, change_group/2,
         copy/2, copy/3, consult/1, script/1, set_cwd/1,
         format_error/1, sendfile/5]).

-record(file_info, {size, type, access, atime, mtime, ctime, mode, links,
                    major_device, minor_device, inode, uid, gid}).

-define(READ, 1).
-define(WRITE, 2).
-define(APPEND, 4).
-define(EXCLUSIVE, 8).
-define(TRUNCATE, 16).

-define(SECONDS_FROM_0_TO_1970, 62167219200).

%% ---------------------------------------------------------------------------
%% Open files
%% ---------------------------------------------------------------------------

open(Name, Modes) when is_list(Modes) ->
    case {path(Name), open_flags(Modes, 0, false)} of
        {error, _} -> {error, badarg};
        {_, {error, _} = Error} -> Error;
        {Path, {Flags, Binary}} ->
            case guard(fun() -> nera_file:open(Path, Flags) end) of
                {ok, Handle} ->
                    {ok, {file_descriptor, nera_file, #{handle => Handle, binary => Binary}}};
                {error, _} = Error -> Error
            end
    end;
open(_, _) ->
    {error, badarg}.

%% Flags accumulate; a file opened only for writing, not appending, is truncated. The options
%% that tune buffering or are ignored by a raw file are accepted and dropped.
open_flags([], Flags, Binary) ->
    Flags1 = case Flags band (?READ bor ?WRITE bor ?APPEND) of
        0 -> Flags bor ?READ;
        _ -> Flags
    end,
    Truncates = Flags1 band ?WRITE =/= 0 andalso Flags1 band (?READ bor ?APPEND) =:= 0,
    Flags2 = case Truncates of
        true -> Flags1 bor ?TRUNCATE;
        false -> Flags1
    end,
    {Flags2, Binary};
open_flags([read | T], F, B) -> open_flags(T, F bor ?READ, B);
open_flags([write | T], F, B) -> open_flags(T, F bor ?WRITE, B);
open_flags([append | T], F, B) -> open_flags(T, F bor ?APPEND bor ?WRITE, B);
open_flags([exclusive | T], F, B) -> open_flags(T, F bor ?EXCLUSIVE, B);
open_flags([binary | T], F, _) -> open_flags(T, F, true);
open_flags([raw | T], F, B) -> open_flags(T, F, B);
open_flags([sync | _], _, _) -> {error, enotsup};
open_flags([directory | T], F, B) -> open_flags(T, F, B);
open_flags([{read_ahead, N} | T], F, B) when is_integer(N), N > 0 -> open_flags(T, F, B);
open_flags([{delayed_write, S, D} | T], F, B) when is_integer(S), is_integer(D) -> open_flags(T, F, B);
open_flags([delayed_write | T], F, B) -> open_flags(T, F, B);
open_flags([read_ahead | T], F, B) -> open_flags(T, F, B);
open_flags([{encoding, latin1} | T], F, B) -> open_flags(T, F, B);
open_flags([compressed | _], _, _) -> {error, enotsup};
open_flags([ram | _], _, _) -> {error, enotsup};
open_flags(_, _, _) -> {error, badarg}.

close({file_descriptor, nera_file, #{handle := Handle}}) ->
    nera_file:close(Handle);
close(_) ->
    {error, badarg}.

read({file_descriptor, nera_file, #{handle := Handle, binary := Binary}}, Size)
        when is_integer(Size), Size >= 0 ->
    shape(nera_file:read(Handle, Size), Binary);
read(_, _) ->
    {error, badarg}.

read_line({file_descriptor, nera_file, #{handle := Handle, binary := Binary}}) ->
    shape(nera_file:read_line(Handle), Binary);
read_line(_) ->
    {error, badarg}.

pread({file_descriptor, nera_file, #{handle := Handle, binary := Binary}}, Position, Size)
        when is_integer(Position), Position >= 0, is_integer(Size), Size >= 0 ->
    shape(nera_file:pread(Handle, Position, Size), Binary);
pread(_, _, _) ->
    {error, badarg}.

%% pread/2 reads each {Position, Size} and stops at the first error.
pread({file_descriptor, nera_file, _} = Fd, Requests) when is_list(Requests) ->
    pread_all(Fd, Requests, []);
pread(_, _) ->
    {error, badarg}.

pread_all(_, [], Acc) -> {ok, lists:reverse(Acc)};
pread_all(Fd, [{Position, Size} | Rest], Acc) ->
    case pread(Fd, Position, Size) of
        {ok, Data} -> pread_all(Fd, Rest, [Data | Acc]);
        eof -> pread_all(Fd, Rest, [eof | Acc]);
        {error, Reason} -> {error, {length(Acc), Reason}}
    end;
pread_all(_, _, _) ->
    {error, badarg}.

shape({ok, Data}, true) -> {ok, Data};
shape({ok, Data}, false) -> {ok, binary_to_list(Data)};
shape(Other, _) -> Other.

write({file_descriptor, nera_file, #{handle := Handle}}, Data) ->
    guard(fun() -> nera_file:write(Handle, Data) end);
write(_, _) ->
    {error, badarg}.

pwrite({file_descriptor, nera_file, #{handle := Handle}}, Position, Data)
        when is_integer(Position), Position >= 0 ->
    guard(fun() -> nera_file:pwrite(Handle, Position, Data) end);
pwrite(_, _, _) ->
    {error, badarg}.

pwrite({file_descriptor, nera_file, _} = Fd, Requests) when is_list(Requests) ->
    pwrite_all(Fd, Requests, 0);
pwrite(_, _) ->
    {error, badarg}.

pwrite_all(_, [], _) -> ok;
pwrite_all(Fd, [{Position, Data} | Rest], N) ->
    case pwrite(Fd, Position, Data) of
        ok -> pwrite_all(Fd, Rest, N + 1);
        {error, Reason} -> {error, {N, Reason}}
    end;
pwrite_all(_, _, _) ->
    {error, badarg}.

%% The native primitives raise badarg for data that is not iodata; a file
%% operation answers {error, badarg} as OTP does.
guard(Fun) ->
    try Fun() catch error:badarg -> {error, badarg} end.

position({file_descriptor, nera_file, #{handle := Handle}}, Location) ->
    case whence(Location) of
        {Whence, Offset} -> nera_file:position(Handle, Whence, Offset);
        error -> {error, badarg}
    end;
position(_, _) ->
    {error, badarg}.

whence(bof) -> {0, 0};
whence(cur) -> {1, 0};
whence(eof) -> {2, 0};
whence(N) when is_integer(N) -> {0, N};
whence({bof, N}) when is_integer(N) -> {0, N};
whence({cur, N}) when is_integer(N) -> {1, N};
whence({eof, N}) when is_integer(N) -> {2, N};
whence(_) -> error.

sync({file_descriptor, nera_file, #{handle := Handle}}) -> nera_file:sync(Handle, false);
sync(_) -> {error, badarg}.

datasync({file_descriptor, nera_file, #{handle := Handle}}) -> nera_file:sync(Handle, true);
datasync(_) -> {error, badarg}.

truncate({file_descriptor, nera_file, #{handle := Handle}}) -> nera_file:truncate(Handle);
truncate(_) -> {error, badarg}.

%% ---------------------------------------------------------------------------
%% Paths
%% ---------------------------------------------------------------------------

%% File names are strings, binaries or atoms; anything else is badarg.
path(Name) when is_binary(Name) -> Name;
path(Name) when is_atom(Name), Name =/= [] -> atom_to_list(Name);
path(Name) when is_list(Name) -> Name;
path(_) -> error.

with_path(Name, Fun) ->
    case path(Name) of
        error -> {error, badarg};
        Path -> guard(fun() -> Fun(Path) end)
    end.

delete(Name) -> with_path(Name, fun(P) -> nera_file:delete(P) end).
make_dir(Name) -> with_path(Name, fun(P) -> nera_file:make_dir(P) end).
del_dir(Name) -> with_path(Name, fun(P) -> nera_file:del_dir(P) end).
read_link(Name) -> with_path(Name, fun(P) -> nera_file:read_link(P) end).
set_cwd(Name) -> with_path(Name, fun(P) -> nera_file:set_cwd(P) end).

rename(From, To) ->
    case {path(From), path(To)} of
        {error, _} -> {error, badarg};
        {_, error} -> {error, badarg};
        {F, T} -> guard(fun() -> nera_file:rename(F, T) end)
    end.

make_symlink(Target, Link) ->
    case {path(Target), path(Link)} of
        {error, _} -> {error, badarg};
        {_, error} -> {error, badarg};
        {T, L} -> guard(fun() -> nera_file:make_symlink(T, L) end)
    end.


%% ---------------------------------------------------------------------------
%% File information
%% ---------------------------------------------------------------------------

read_file_info(Name) -> read_file_info(Name, []).

read_file_info(Name, Options) ->
    info(Name, Options, true).

read_link_info(Name) -> read_link_info(Name, []).

read_link_info(Name, Options) ->
    info(Name, Options, false).

info(Name, Options, Follow) ->
    case {path(Name), time_type(Options)} of
        {error, _} -> {error, badarg};
        {_, error} -> {error, badarg};
        {Path, Type} ->
            case guard(fun() -> nera_file:stat(Path, Follow) end) of
                {ok, Raw} -> {ok, to_info(Raw, Type)};
                {error, _} = Error -> Error
            end
    end.

time_type(Options) when is_list(Options) ->
    case [T || {time, T} <- Options] of
        [] -> local;
        [Type | _] when Type =:= local; Type =:= universal; Type =:= posix -> Type;
        _ -> error
    end;
time_type(_) ->
    error.

to_info({Size, Type, Access, ATime, MTime, CTime, Mode, Links, Major, Minor, Inode, Uid, Gid}, Time) ->
    #file_info{size = Size, type = Type, access = Access,
               atime = from_posix(ATime, Time), mtime = from_posix(MTime, Time),
               ctime = from_posix(CTime, Time), mode = Mode, links = Links,
               major_device = Major, minor_device = Minor, inode = Inode,
               uid = Uid, gid = Gid}.

from_posix(Seconds, posix) -> Seconds;
from_posix(Seconds, universal) ->
    calendar:system_time_to_universal_time(Seconds, second);
from_posix(Seconds, local) ->
    calendar:system_time_to_universal_time(Seconds + nera_file:local_offset(Seconds), second).

to_posix(undefined, _) -> undefined;
to_posix(Seconds, posix) when is_integer(Seconds) -> Seconds;
to_posix({{_, _, _}, {_, _, _}} = DateTime, universal) ->
    calendar:universal_time_to_system_time(DateTime);
to_posix({{_, _, _}, {_, _, _}} = DateTime, local) ->
    Universal = calendar:universal_time_to_system_time(DateTime),
    Universal - nera_file:local_offset(Universal);
to_posix(_, _) -> error.

write_file_info(Name, Info) -> write_file_info(Name, Info, []).

write_file_info(Name, #file_info{} = Info, Options) ->
    case {path(Name), time_type(Options)} of
        {error, _} -> {error, badarg};
        {_, error} -> {error, badarg};
        {Path, Type} ->
            ATime = to_posix(Info#file_info.atime, Type),
            MTime = to_posix(Info#file_info.mtime, Type),
            case lists:member(error, [ATime, MTime]) of
                true -> {error, badarg};
                false -> apply_info(Path, Info, ATime, MTime)
            end
    end;
write_file_info(_, _, _) ->
    {error, badarg}.

apply_info(Path, Info, ATime, MTime) ->
    Mode = Info#file_info.mode,
    Uid = Info#file_info.uid,
    Gid = Info#file_info.gid,
    case (Mode =:= undefined orelse is_integer(Mode))
            andalso is_optional_int(Uid) andalso is_optional_int(Gid) of
        false -> {error, badarg};
        true ->
          case valid_id(Uid) andalso valid_id(Gid) of
            false -> {error, einval};
            true ->
            case guard(fun() -> nera_file:set_info(Path, Mode, ATime, MTime) end) of
                ok ->
                    case {Uid, Gid} of
                        {undefined, undefined} -> ok;
                        _ -> guard(fun() -> nera_file:set_owner(Path, Uid, Gid) end)
                    end;
                {error, _} = Error -> Error
            end
          end
    end.

is_optional_int(undefined) -> true;
is_optional_int(Value) -> is_integer(Value).

%% 16#FFFFFFFF is chown's "leave unchanged", so it is not a usable id.
valid_id(undefined) -> true;
valid_id(Id) -> Id >= 0 andalso Id < 16#FFFFFFFF.

change_mode(Name, Mode) when is_integer(Mode) ->
    write_file_info(Name, #file_info{mode = Mode}, [{time, posix}]);
change_mode(_, _) ->
    {error, badarg}.

change_owner(Name, Uid) -> change_owner(Name, Uid, undefined).

change_owner(Name, Uid, Gid) ->
    write_file_info(Name, #file_info{uid = Uid, gid = Gid}, [{time, posix}]).

change_group(Name, Gid) ->
    write_file_info(Name, #file_info{gid = Gid}, [{time, posix}]).

%% ---------------------------------------------------------------------------
%% Copy
%% ---------------------------------------------------------------------------

copy(Source, Destination) ->
    copy(Source, Destination, infinity).

%% A name, {Name, Modes} or an open file serves as either end; only the files
%% opened here are closed. One loop copies bytes for every length, so the
%% destination never takes the source's permissions.
copy(Source, Destination, Length)
        when Length =:= infinity; is_integer(Length), Length >= 0 ->
    case open_end(Source, [read, binary]) of
        {ok, In, CloseIn} ->
            Result = case open_end(Destination, [write, binary]) of
                {ok, Out, CloseOut} ->
                    R = copy_chunks(In, Out, Length, 0),
                    CloseOut(),
                    R;
                {error, _} = Error -> Error
            end,
            CloseIn(),
            Result;
        {error, _} = Error -> Error
    end;
copy(_, _, _) ->
    {error, badarg}.

open_end({file_descriptor, nera_file, _} = Fd, _) ->
    {ok, Fd, fun() -> ok end};
open_end({Name, Modes}, Base) when is_list(Modes) ->
    opened(open(Name, Modes ++ Base));
open_end(Name, Base) ->
    opened(open(Name, Base)).

opened({ok, Fd}) -> {ok, Fd, fun() -> close(Fd) end};
opened({error, _} = Error) -> Error.

copy_chunks(In, Out, Length, Copied) ->
    Want = case Length of
        infinity -> 65536;
        _ -> min(65536, Length - Copied)
    end,
    case Want =< 0 of
        true -> {ok, Copied};
        false ->
            case read(In, Want) of
                {ok, Data} ->
                    case write(Out, Data) of
                        ok -> copy_chunks(In, Out, Length, Copied + iolist_size(Data));
                        {error, _} = Error -> Error
                    end;
                eof -> {ok, Copied};
                {error, _} = Error -> Error
            end
    end.

%% ---------------------------------------------------------------------------
%% sendfile
%% ---------------------------------------------------------------------------

%% sendfile(Fd, Socket, Offset, Bytes, Options) -> {ok, BytesSent} | {error, Reason}
%% Bytes 0 sends to the end of the file. One loop of preads and sends serves
%% every backend; no platform sendfile call is needed.
sendfile({file_descriptor, nera_file, #{handle := Handle}}, Socket, Offset, Bytes, Options)
        when is_integer(Offset), Offset >= 0, is_integer(Bytes), Bytes >= 0, is_list(Options) ->
    case chunk_size(Options) of
        error -> {error, badarg};
        ChunkSize ->
            Send = case is_function(Socket, 1) of
                true -> Socket;
                false -> fun(Data) -> gen_tcp:send(Socket, Data) end
            end,
            send_chunks(Handle, Send, Offset, Bytes, ChunkSize, 0)
    end;
sendfile(_, _, _, _, _) ->
    {error, badarg}.

%% OTP's default chunk is 20 MB and its largest is 128 MB.
chunk_size(Options) ->
    case lists:keyfind(chunk_size, 1, Options) of
        false -> 20 * 1024 * 1024;
        {chunk_size, N} when is_integer(N), N > 0 -> min(N, 128 * 1024 * 1024);
        _ -> error
    end.

send_chunks(_, _, _, Bytes, _, Sent) when Bytes > 0, Sent >= Bytes ->
    {ok, Sent};
send_chunks(Handle, Send, Offset, Bytes, ChunkSize, Sent) ->
    Want = case Bytes of
        0 -> ChunkSize;
        _ -> min(ChunkSize, Bytes - Sent)
    end,
    case nera_file:pread(Handle, Offset + Sent, Want) of
        {ok, Data} ->
            case Send(Data) of
                ok -> send_chunks(Handle, Send, Offset, Bytes, ChunkSize, Sent + byte_size(Data));
                {error, _} = Error -> Error
            end;
        eof -> {ok, Sent};
        {error, _} = Error -> Error
    end.

%% ---------------------------------------------------------------------------
%% consult and script
%% ---------------------------------------------------------------------------

consult(Name) ->
    case read_file(Name) of
        {ok, Binary} -> parse_terms(Binary);
        {error, _} = Error -> Error
    end.

%% script/1 evaluates a file of expressions and returns the last value. Nera
%% has no evaluator, so a script made only of literal terms is accepted and a
%% script that computes anything gets a parse error for the first expression
%% that is not a term.
script(Name) ->
    case consult(Name) of
        {ok, []} -> {ok, []};
        {ok, Terms} -> {ok, lists:last(Terms)};
        {error, _} = Error -> Error
    end.

read_file(Name) ->
    case path(Name) of
        error -> {error, badarg};
        Path -> file:read_file(Path)
    end.

parse_terms(Binary) ->
    case nera_terms:parse(Binary) of
        {ok, _} = Ok -> Ok;
        {error, {Line, Module, Reason}} -> {error, {Line, Module, Reason}}
    end.

%% ---------------------------------------------------------------------------
%% format_error
%% ---------------------------------------------------------------------------

format_error({_Line, erl_parse, Message}) -> lists:flatten(Message);
format_error({_Line, erl_scan, {illegal, Kind}}) -> lists:flatten(["illegal ", atom_to_list(Kind)]);
format_error({_Line, erl_scan, Other}) -> lists:flatten(["scan error: ", term_text(Other)]);
format_error(badarg) -> "bad argument";
format_error(terminated) -> "the file server process is terminated";
format_error(system_limit) -> "a system limit was hit, probably not enough ports";
format_error(Reason) when is_atom(Reason) ->
    case posix_message(Reason) of
        unknown -> "unknown POSIX error: " ++ atom_to_list(Reason);
        Message -> Message
    end;
format_error(Reason) ->
    lists:flatten(["unknown error: ", term_text(Reason)]).

term_text(Term) ->
    lists:flatten(io_lib:format("~p", [Term])).

posix_message(eacces) -> "permission denied";
posix_message(eagain) -> "resource temporarily unavailable";
posix_message(ebadf) -> "bad file number";
posix_message(ebusy) -> "file busy";
posix_message(eexist) -> "file already exists";
posix_message(efault) -> "bad address in system call argument";
posix_message(efbig) -> "file too large";
posix_message(eintr) -> "interrupted system call";
posix_message(einval) -> "invalid argument";
posix_message(eio) -> "I/O error";
posix_message(eisdir) -> "illegal operation on a directory";
posix_message(eloop) -> "too many levels of symbolic links";
posix_message(emfile) -> "too many open files";
posix_message(emlink) -> "too many links";
posix_message(enametoolong) -> "file name too long";
posix_message(enfile) -> "file table overflow";
posix_message(enodev) -> "no such device";
posix_message(enoent) -> "no such file or directory";
posix_message(enomem) -> "not enough memory";
posix_message(enospc) -> "no space left on device";
posix_message(enotblk) -> "block device required";
posix_message(enotdir) -> "not a directory";
posix_message(enotsup) -> "operation not supported";
posix_message(enxio) -> "no such device or address";
posix_message(eperm) -> "not owner";
posix_message(epipe) -> "broken pipe";
posix_message(erofs) -> "read-only file system";
posix_message(espipe) -> "invalid seek";
posix_message(esrch) -> "no such process";
posix_message(estale) -> "stale remote file handle";
posix_message(exdev) -> "cross-device link";
posix_message(enotempty) -> "directory not empty";
posix_message(eaddrinuse) -> "address already in use";
posix_message(eaddrnotavail) -> "can't assign requested address";
posix_message(eafnosupport) -> "address family not supported by protocol family";
posix_message(econnaborted) -> "software caused connection abort";
posix_message(econnrefused) -> "connection refused";
posix_message(econnreset) -> "connection reset by peer";
posix_message(edestaddrreq) -> "destination address required";
posix_message(ehostunreach) -> "host is unreachable";
posix_message(emsgsize) -> "message too long";
posix_message(enetunreach) -> "network is unreachable";
posix_message(enotconn) -> "socket is not connected";
posix_message(enotsock) -> "socket operation on non-socket";
posix_message(etimedout) -> "connection timed out";
posix_message(_) -> unknown.
