//! ZKP 成绩选择性披露 · 最小原型
//!
//! 证明什么：我知道一场跑步的距离 D 和时间 T，使得 D ≥ 公开门槛（比如全马 42195 米），
//! 且成绩绑定在一个公开承诺 H 上；验证者只看到「达标了」，看不到 D 和 T 的具体值。
//!
//! ★边界（必须和 README 说的一致）★
//! ZKP 只证明「计算没被篡改」——证明者确实知道一组满足约束的 (D,T)，
//! 且这组数对应承诺 H。**它不证明这几公里是真的跑出来的**：
//! 任何人都能自己造一组假数据、算出合法承诺、生成合法证明。
//! 所以这东西只能叫「不暴露具体成绩的达标证明」，**不能当防作弊**。
//! 真要防作弊得靠佳明官方签名数据或现场裁判，那不是密码学能解决的。
//!
//! 这个原型是独立 crate，不属于 ferry 默认构建（见 Cargo.toml 注释）。

use ark_bls12_381::{Bls12_381, Fr};
use ark_groth16::Groth16;
use ark_r1cs_std::alloc::AllocVar;
use ark_r1cs_std::cmp::CmpGadget;
use ark_r1cs_std::eq::EqGadget;
use ark_r1cs_std::fields::fp::FpVar;
use ark_r1cs_std::uint64::UInt64;
use ark_relations::r1cs::{ConstraintSynthesizer, ConstraintSystemRef};
use ark_snark::SNARK;
use ark_std::rand::rngs::StdRng;
use ark_std::rand::SeedableRng;
use sha2::{Digest, Sha256};

/// 电路的公开输入：门槛和承诺。
#[derive(Clone, Debug)]
pub struct Public {
    /// 达标门槛，米（全马 42195）
    pub threshold_m: u64,
    /// 成绩承诺：sha256(distance_m | duration_secs | salt) 的前 31 字节，映射到域元素
    pub commitment: Fr,
}

/// 电路的私密 witness：真实的距离、时间、盐。
#[derive(Clone, Debug)]
pub struct Secret {
    pub distance_m: u64,
    pub duration_secs: u64,
    pub salt: [u8; 16],
}

/// 把 (距离, 时间, 盐) 压成一个域元素承诺。
///
/// 用 sha256 而不是电路内的 Poseidon：这里只是原型，承诺在电路**外**算好
/// 当公开输入，电路内只证明「我重算的承诺等于它」——但 sha256 在 R1CS 里极贵，
/// 所以原型改为「承诺 = D + T·2^32 + salt_low」的线性绑定（见下面 circuit），
/// 它不抗碰撞，仅用于演示结构。**生产必须换 Poseidon / Rescue 电路内哈希**。
pub fn linear_commitment(s: &Secret) -> Fr {
    let mut v = Fr::from(s.distance_m);
    v += Fr::from(s.duration_secs) * Fr::from(1u64 << 32);
    v += Fr::from(u64::from_le_bytes(s.salt[..8].try_into().expect("salt 是 16 字节")));
    v
}

/// 成绩电路：私密输入 (D,T,salt)，公开输入 (threshold, commitment)。
/// 约束 1：D ≥ threshold（真正的范围证明，验证者看不到 D）
/// 约束 2：D + T·2^32 + salt_low == commitment（绑定成绩，不能换一组数还过验证）
#[derive(Clone)]
pub struct RaceCircuit {
    pub public: Public,
    pub secret: Option<Secret>,
}

impl ConstraintSynthesizer<Fr> for RaceCircuit {
    fn generate_constraints(self, cs: ConstraintSystemRef<Fr>) -> ark_relations::r1cs::Result<()> {
        // 门槛是写死在电路里的公开常量（全马就是 42195m），不占公开输入槽位。
        // 注意：UInt64::new_input 会按位分配 64 个公开变量，除非想让验证者每次
        // 传不同门槛，否则别用它——那会让 vk 膨胀到 65 个输入。
        let threshold = UInt64::constant(self.public.threshold_m);
        // 唯一公开输入：成绩承诺（单个域元素）
        let commitment = FpVar::new_input(cs.clone(), || Ok(self.public.commitment))?;

        // 私密 witness
        let distance = UInt64::new_witness(cs.clone(), || {
            Ok(self.secret.as_ref().map(|s| s.distance_m).unwrap_or(0))
        })?;
        let duration = UInt64::new_witness(cs.clone(), || {
            Ok(self
                .secret
                .as_ref()
                .map(|s| s.duration_secs)
                .unwrap_or(0))
        })?;
        let salt_low = UInt64::new_witness(cs.clone(), || {
            Ok(self
                .secret
                .as_ref()
                .map(|s| u64::from_le_bytes(s.salt[..8].try_into().expect("salt 16 字节")))
                .unwrap_or(0))
        })?;

        // 约束 1：distance >= threshold
        let ge = distance.is_ge(&threshold)?;
        ge.enforce_equal(&ark_r1cs_std::boolean::Boolean::Constant(true))?;

        // 约束 2：线性承诺绑定（原型用线性哈希，生产换 Poseidon）
        // UInt64::to_fp() 把 64 位 witness 无损转成域元素（bits → 加权和）
        let d = distance.to_fp()?;
        let t = duration.to_fp()?;
        let s = salt_low.to_fp()?;
        let shift = FpVar::<Fr>::Constant(Fr::from(1u64 << 32));
        let recomputed = &d + &t * &shift + &s;
        recomputed.enforce_equal(&commitment)?;

        Ok(())
    }
}

fn main() {
    let mut rng = StdRng::seed_from_u64(20261213);

    let secret = Secret {
        distance_m: 42_195,
        duration_secs: 12_600,
        salt: [7u8; 16],
    };
    let public = Public {
        threshold_m: 42_195,
        commitment: linear_commitment(&secret),
    };

    println!("=== Setup（只做一次，真实系统要可信仪式）===");
    let (pk, vk) = Groth16::<Bls12_381>::circuit_specific_setup(
        RaceCircuit {
            public: public.clone(),
            secret: None,
        },
        &mut rng,
    )
    .expect("setup 失败");

    println!("=== Prove（私密输入不进公开输入）===");
    let proof = Groth16::<Bls12_381>::prove(
        &pk,
        RaceCircuit {
            public: public.clone(),
            secret: Some(secret.clone()),
        },
        &mut rng,
    )
    .expect("proving 失败");

    println!("vk 公开输入槽位: {}（含常数 1，应只有 2 = 1 个承诺 + 常数）", vk.gamma_abc_g1.len());
    let public_inputs = [public.commitment];

    println!("=== Verify：真成绩 === ");
    let ok = Groth16::<Bls12_381>::verify(&vk, &public_inputs, &proof)
        .expect("verify 出错");
    println!("验证结果：{ok}（应为 true）");

    println!("=== Verify：换一个承诺（应 false）===");
    let bad_inputs = [Fr::from(12345u64)];
    let bad = Groth16::<Bls12_381>::verify(&vk, &bad_inputs, &proof).expect("verify 出错");
    println!("验证结果：{bad}（应为 false）");

    println!("=== 未达标者能不能证明？===");
    // 造一个只跑了 10km 的人，试图证明自己全马达标
    let short = Secret {
        distance_m: 10_000,
        duration_secs: 3_000,
        salt: [9u8; 16],
    };
    let short_public = Public {
        threshold_m: 42_195, // 同样的全马门槛
        commitment: linear_commitment(&short),
    };
    let short_proof = Groth16::<Bls12_381>::prove(
        &pk,
        RaceCircuit {
            public: short_public.clone(),
            secret: Some(short),
        },
        &mut rng,
    );
    match &short_proof {
        Err(e) => {
            println!("短距离证明生成失败（符合预期）：{e}");
        }
        Ok(p) => {
            let verified = Groth16::<Bls12_381>::verify(&vk, &[short_public.commitment], p)
                .expect("verify 出错");
            println!("短距离证明验证结果：{verified}（应为 false）");
            assert!(!verified, "短距离证明不该通过验证——范围约束失效！");
        }
    }

    // 原型用线性承诺（电路内便宜），生产必须换 Poseidon。
    // 这里打印 sha256 只是提醒：线性承诺不抗碰撞，不能上生产。
    let note = format!("{:x}", Sha256::digest(b"linear commitment is NOT collision-resistant"));
    println!("原型提示（生产换 Poseidon，线性承诺不抗碰撞）：{note}");

    assert!(ok, "真成绩必须验证通过");
    assert!(!bad, "换承诺必须验证失败");
}
