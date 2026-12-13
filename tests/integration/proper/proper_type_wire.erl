-module(proper_type_wire).
-export_type([payload/0]).

-type payload() :: [byte(), ...].
