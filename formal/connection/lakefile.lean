import Lake
open Lake DSL

package «ferry-connection»

@[default_target]
lean_lib ConnectionSpec

@[default_target]
lean_exe parity where
  root := `Parity
