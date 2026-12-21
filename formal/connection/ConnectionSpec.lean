/-!
Ferry 连接判定独立规格：只描述「看到哪些设备 → 打开谁 / 等 Garmin 切 MTP / 报错」，
不引用任何 Rust 代码。它回答「规则该是什么」；`Parity.lean` 与
`src/device/attach.rs` 逐组合对账，确保两边一致。
-/

namespace Ferry.Connection

inductive Rank where
  | vendorId
  | vendorName
  | productName
  | other
deriving Repr, DecidableEq, BEq

structure Device where
  rank : Rank
  productId : Nat
  guessOnly : Bool
deriving Repr, DecidableEq

inductive Outcome where
  | opened (index : Nat)
  | waitGarmin
  | notReady (productId : Nat)
  | noDevice
  | ambiguous
deriving Repr, DecidableEq

/-- Garmin USB 模式（不是 MTP）的 product id。 -/
def garminModePid : Nat := 3

/-- 认出 Garmin 的优先级：厂商号 < 厂商名 < 产品名。 -/
def rankOrder : Rank → Nat
  | .vendorId => 0
  | .vendorName => 1
  | .productName => 2
  | .other => 3

/-- 找优先级最高的 Garmin（同优先级取先出现的）。 -/
def findGarminFrom (idx : Nat) (best : Option (Nat × Nat)) : List Device → Option (Nat × Nat)
  | [] => best
  | d :: rest =>
    let next :=
      match d.rank with
      | .other => best
      | r =>
        match best with
        | none => some (idx, rankOrder r)
        | some (_, br) =>
          if rankOrder r < br then some (idx, rankOrder r) else best
    findGarminFrom (idx + 1) next rest

def findGarmin (ds : List Device) : Option Nat :=
  match findGarminFrom 0 none ds with
  | none => none
  | some (i, _) => some i

def pickOutcome (garmin : Option Nat) (count : Nat) : Outcome :=
  match garmin with
  | some i => .opened i
  | none =>
    if count = 1 then .opened 0
    else if count = 0 then .noDevice
    else .ambiguous

/-- Garmin USB 模式（0003，或只是按端点布局猜出来的 Garmin）不算 MTP 就绪。 -/
def isGarminMode (d : Device) : Bool :=
  match d.rank with
  | .vendorId => d.productId == garminModePid || d.guessOnly
  | _ => false

def resolveOpened (ds : List Device) (i : Nat) (timeLeft : Bool) : Outcome :=
  match ds[i]? with
  | none => .noDevice
  | some d =>
    if isGarminMode d then
      (if timeLeft then .waitGarmin else .notReady d.productId)
    else
      .opened i

def planScan (ds : List Device) (waiting timeLeft : Bool) : Outcome :=
  if ds.isEmpty && waiting && timeLeft then
    .waitGarmin
  else
    match pickOutcome (findGarmin ds) ds.length with
    | .opened i => resolveOpened ds i timeLeft
    | other => other

-- ============================================================
-- 一般定理：不依赖具体样例，对所有设备列表 / 标志成立。
-- ============================================================

/-- 承诺 C1/C2：只要判定为 `opened i`，下标 i 指向的设备绝不是
Garmin USB 模式（0003 或端点猜测）。 -/
theorem opened_never_garmin_mode (ds : List Device) (waiting timeLeft : Bool) (i : Nat)
    (h : planScan ds waiting timeLeft = .opened i) :
    ∀ d, ds[i]? = some d → isGarminMode d = false := by
  intro d hd
  unfold planScan at h
  by_cases hw : ds.isEmpty && waiting && timeLeft
  · rw [if_pos hw] at h
    cases h
  · rw [if_neg hw] at h
    cases hp : pickOutcome (findGarmin ds) ds.length with
    | opened j =>
      simp [hp, resolveOpened] at h
      cases hd' : ds[j]? with
      | none =>
        rw [hd'] at h
        cases h
      | some d' =>
        simp [hd'] at h
        by_cases hg : isGarminMode d' = true
        · simp [hg] at h
          split at h
          · cases h
          · cases h
        · simp [hg] at h
          cases h
          rw [hd'] at hd
          cases hd
          cases hb : isGarminMode d <;> simp_all
    | waitGarmin => rw [hp] at h; cases h
    | notReady _ => rw [hp] at h; cases h
    | noDevice => rw [hp] at h; cases h
    | ambiguous => rw [hp] at h; cases h

/-- 承诺 C4（单台 Garmin USB 模式设备）：预算内等待、预算耗尽明确报
`notReady`，绝不 `opened`。 -/
theorem single_garmin_usb_waits_or_reports (d : Device) (waiting timeLeft : Bool)
    (h : isGarminMode d = true) :
    planScan [d] waiting timeLeft =
      (if timeLeft then .waitGarmin else .notReady d.productId) := by
  have hr : d.rank = .vendorId := by
    cases d with
    | mk r p g =>
      cases r <;> simp_all [isGarminMode]
  have hf : findGarmin [d] = some 0 := by
    simp [findGarmin, findGarminFrom, hr, rankOrder]
  simp [planScan, resolveOpened, hf, pickOutcome, h]

/-- 承诺 C4（空窗边界）：等待中设备暂时消失，预算内继续等，预算耗尽报无设备。 -/
theorem empty_list_wait_or_no_device (waiting timeLeft : Bool) :
    planScan [] waiting timeLeft =
      (if waiting && timeLeft then .waitGarmin else .noDevice) := by
  simp [planScan, findGarmin, findGarminFrom, pickOutcome]

end Ferry.Connection
