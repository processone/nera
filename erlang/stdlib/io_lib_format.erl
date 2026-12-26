%% Project-owned subset of io_lib_format.
-module(io_lib_format).
-export([fwrite_g/1]).

%% The shortest digits that read back as the same float, as ~g prints.
fwrite_g(Float) when is_float(Float) -> float_to_list(Float, [short]).
