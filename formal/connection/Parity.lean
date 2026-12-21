import ConnectionSpec

open Ferry.Connection

def pool : List Device :=
  [ { rank := .other,       productId := 0x6860, guessOnly := false }  -- 手机
  , { rank := .other,       productId := 0x0001, guessOnly := false }  -- 相机
  , { rank := .other,       productId := 0x5678, guessOnly := true  }  -- 未知（端点猜测）
  , { rank := .vendorId,    productId := 0x0003, guessOnly := true  }  -- Garmin USB 模式
  , { rank := .vendorId,    productId := 0x50a1, guessOnly := true  }  -- 只是端点猜出来的
  , { rank := .vendorId,    productId := 0x50a1, guessOnly := false }  -- 真 MTP
  , { rank := .vendorName,  productId := 0x0003, guessOnly := true  }  -- 按厂商名认出的
  ]

def deviceCode (d : Device) : String :=
  let r := match d.rank with
    | .vendorId => "V"
    | .vendorName => "N"
    | .productName => "P"
    | .other => "O"
  let g := if d.guessOnly then "1" else "0"
  s!"{r}:{d.productId}:{g}"

def joinSemi : List String → String
  | [] => ""
  | [x] => x
  | x :: xs => x ++ ";" ++ joinSemi xs

def listCode : List Device → String
  | [] => "-"
  | ds => joinSemi (ds.map deviceCode)

def outcomeCode : Outcome → String
  | .opened i => s!"open:{i}"
  | .waitGarmin => "wait"
  | .notReady p => s!"notready:{p}"
  | .noDevice => "err:nodevice"
  | .ambiguous => "err:ambiguous"

def listsOfLength : Nat → List (List Device)
  | 0 => [[]]
  | n + 1 => (listsOfLength n).flatMap fun l => pool.map fun d => l ++ [d]

def allLists : List (List Device) :=
  (List.range 3).flatMap listsOfLength

def main : IO Unit := do
  IO.println "waiting,time_left,devices,outcome"
  for ds in allLists do
    for waiting in [false, true] do
      for timeLeft in [false, true] do
        IO.println s!"{waiting},{timeLeft},{listCode ds},{outcomeCode (planScan ds waiting timeLeft)}"
