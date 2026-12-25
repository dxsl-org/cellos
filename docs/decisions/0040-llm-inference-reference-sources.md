# ADR-0040 — Reference sources for later LLM inference work (EwokOS KUDA and the 2026 C/asm/Rust engines)

**Date:** 2026-12-10
**Status:** Proposed — deferred. Records what to study and what not to take; it schedules nothing. Each work item below starts only when its trigger holds and goes through its own plan.
**Decider:** Cellos maintainer (owner). The request (2026-12-10): record the EwokOS findings as a decision for later, and survey new LLM engines written in C, assembly and Rust in one pass.
**Related:** [ADR-0030](0030-license-model-and-copyleft-boundary.md), [ADR-0033](0033-x86-intel-igpu-native-compute.md), [Spec 24](../specs/24-ai-inference-architecture.md)

## Context

- Inference in Cellos is CPU-only (`libs/gguf-rs`, `libs/tensor-math`, `libs/ai-engine`, `cells/services/ai`).
  - The engine accepts one architecture: `general.architecture == "llama"`. GQA is supported through `head_count_kv`.
  - Weights may be `Q8_0`, `F16` or `F32`. `Q4_0` is parsed but reported as unsupported, and there are no K-quants. Most published small models ship as `Q4_K_M`.
- GPU compute follows ADR-0033: an Intel iGPU, Vulkan compute only, and no new GPU API. Its driver phase (G2) has not started.
- [EwokOS](https://github.com/MisaZhu/ewokos) (Apache-2.0) has shipped a working GPU and LLM stack:
  - `projects/kuda`: a CUDA-driver-API-shaped layer;
  - `projects/llm`: a GGUF engine in C;
  - per-board GPU drivers (Adreno 690, VideoCore V3D, GA10B).
- During 2026 many small, from-scratch engines appeared in C, assembly and Rust. Several of them target the same problems Cellos has: no hosted stack, CPU-first execution, and exact output.
- Snapshot taken 2026-12-10. Every throughput figure in this ADR is the project's own claim; none was reproduced.

## Decision

### 1. Not adopted

| Item | Reason |
|---|---|
| KUDA API (`ku*`, CUDA driver-API shape) | ADR-0033 §3 says no new GPU API: applications use Vulkan compute. |
| EwokOS GPU drivers (`libadreno`, `libvideocore`, `libga10b`) | No overlap with the ADR-0033 target hardware. They program the GPU with physical addresses (`pa == iova`, no IOMMU), which contradicts ADR-0033 §4 (DMA isolation `Required`). GA10B also needs NVIDIA's signed firmware chain. |
| NVIDIA-specific paths (KUDA cubins, llm.asm hand-written SASS) | NVIDIA is reached through a Linux driver domain running NVIDIA's own CUDA stack ([ADR-0041](0041-nvidia-gpu-driver-domain-first.md)), not through Cellos-side cubin loading. Cubins are nvcc output. |
| Code from copyleft, source-available or closed projects (vulkanforge GPL-3.0; silicate zero AGPL-3.0; RustingStrata under its own "RustingStrata License 1.0", which requires copies to keep that licence and forbids selling the engine; AetherOS, no published source) | ADR-0030. Ideas and published measurements only. |

### 2. Reference list

| Project | Language, licence | What to study | Feeds |
|---|---|---|---|
| EwokOS `projects/llm` (`libs/engine/src/llm.c`, `libs/gguf/src/quant.c`, `docs/handover.md`) | C, Apache-2.0 | One `arch_def` row per model family (flags, not scattered `if arch` branches); a double-precision reference forward used as the oracle; fused-weight shadow views. Handover §4 gotcha: GGUF `attn_q`/`attn_k` need the interleaved-pair RoPE for llama/mistral, and using the NeoX split-half variant was the proven cause of degenerate output. Gemma folds γ+1 into the weights at load time. | W1, W2 |
| EwokOS `projects/kuda` (`backend_sim.c`, `ops/*.cu`, `ops/sim_kernels.c`) | C/CUDA, Apache-2.0 | Every operator has a C twin; the twin and the accelerated path receive the same packed parameter window, which cross-checks the parameter ABI (`sim_abi_matches`). Algorithms for Q4_K/Q5_K/Q6_K GEMV, GQA decode attention, RoPE variants, and the fused add+rmsnorm+GEMV kernel. | W1, W2 |
| EwokOS `hardwares/qcom/8gen3/system/libs/kuda/shaders/*.comp` | GLSL ES 3.10, Apache-2.0 | 38 compute shaders covering a whole decode step. They use std430 buffers and `shared` memory and no subgroup operations, so moving them to Vulkan GLSL 450 means turning each `uniform int pN` into a push constant. Workgroup shapes are tuned for Adreno (wave 64) and must be retuned for Xe. | W3 |
| [krafla](https://github.com/JonPark0/krafla) | C11, MIT | Kernels chosen per ISA at compile time (SSE2 up to AVX-512 VNNI; ARMv7 NEON up to SVE) with no runtime dispatch, which suits fixed-target Cellos images. Q4_0 block scales are fitted rather than rounded. | W1 |
| [gwenedeg](https://github.com/j3k0/gwenedeg) | C, MIT | Output bit-identical whatever the thread count, prefill chunk size or batch size; golden references kept per ISA and compiler; exact MTP speculative decoding; repacked K-quant layouts for VNNI/AVX2. | W1, W2 |
| [bitnet.c](https://github.com/artalis-io/bitnet.c) | C11, MIT | Module split (model anatomy, quant formats, planning, CPU execution, GPU op emission); an immutable shared model with per-request session state; more than 20 GGUF formats; a fallback path for backend gaps. | W1 |
| [llm.asm](https://github.com/alesha-pro/llm.asm) and [ringzero](https://github.com/tcsenpai/ringzero) | NASM, MIT; Rust `no_std` | A Q8_0/Q4_0/Q4_K CPU engine in assembly with 64/64 greedy parity against PyTorch. A Limine-booted `no_std` Rust OS runs that engine in ring 0. The model is a boot module mapped with huge pages. The [Better Stack review](https://betterstack.com/community/guides/ai/llm-asm-bare-metal-inference/) shows the same engine at about +5% outside Linux: the OS boundary costs little. | W1, W4 |
| [infr](https://github.com/kryptic-sh/infr) | Rust, MIT | Vulkan-first engine (`ash`, SPIR-V shaders compiled with `glslc`) with a CPU reference behind one `Backend` trait. Intel is reached through Vulkan; cooperative-matrix matmul and in-shader dequantisation. This is the closest public analogue of the ADR-0033 application side. | W3 |
| llama.cpp Vulkan backend, including [PR #24406](https://github.com/ggml-org/llama.cpp/pull/24406) | C++/GLSL, MIT | Flash-attention kernels tuned for Intel Xe-LPG+/Xe2/Xe3, and the reference to measure Cellos against Linux on the same machine (ADR-0033, Consequences). | W3 |
| [AetherOS showcase](https://github.com/danielforface/AetherOS-Showcase) | Rust `no_std`; evidence only | A bare-metal OS that drives an Intel Gen9 iGPU itself for hybrid CPU/iGPU decode (Llama-3.2-1B Q4_K_M, about 7.08 tok/s on UHD 630). Its evidence format is useful: promotion and rejection gates, exactness telemetry, failure lineage. No code to take. | W3, W4 |
| [cpubrrr](https://github.com/arizqi/cpubrrr) | Rust, Apache-2.0 | Benchmark discipline. "A baseline is a configuration, not a binary": a CPU baseline must be forced CPU-only and measured at the same token positions. | W2 |
| [sabrewing](https://github.com/Schneewolf-Labs/sabrewing) (fork of colibrì) | C, Apache-2.0 (upstream `NOTICE` must be kept) | CPU-first MoE runtime (AVX2 and AVX-512 BF16/VNNI tiers) with a VRAM↔RAM↔NVMe expert hierarchy (io_uring, pin + LRU). Its measured lesson: when the model does not fit in RAM, about 94% of expert loads are cold first touches, so a cache policy cannot help and capacity is the only static lever. Also: next-layer prefetch (`PILOT`); continuous batching with group-by-expert GEMM, so each expert is read once per step; a token-exact oracle against `transformers` plus a double-precision kernel check; per-model descriptors over one MoE core (`moe_*.h`). `CACHE_ROUTE` changes which experts run and stays off by default. GPU code is CUDA/Metal only. | W5, W2 |
| [Keyhole](https://github.com/iTroy0/Keyhole) | Rust, Apache-2.0 | MoE on Vulkan (wgpu, WGSL kernels lowered to SPIR-V). Three tiers (VRAM, locked RAM, SSD); the CPU computes RAM-resident experts in place, at the same time as the GPU, so no expert crosses the bus. Placement starts from a routing profile recorded at warm-up. RAM eviction is "kept by worth", (1 + count)² / (1 + tokens since last use) with a 400-token half-life: 14% fewer SSD reads than LRU on recorded routing. Exact MTP and prompt-lookup drafting; CPU kernels bit-identical on AVX-512 and AVX2; GGUF K-quants and IQ4. `docs/negative-results.md` lists what did not pay, with numbers. Tested only on Windows with one AMD card. | W5, W3 |
| [RustingStrata](https://github.com/RustingStudio/RustingStrata) | Rust, source-available (see §1) | Experts that do not fit in VRAM run on the CPU alongside the GPU; a per-machine `calibrate` step writes the fastest settings; batched serving reads each expert once per step; parity with llama.cpp (`tools/parity.py`) gates every change. Its Vulkan path needs Vulkan 1.3 with `shaderFloat64`. Ideas only. | W5 |

### 3. Deferred work items

| Item | Content | Trigger |
|---|---|---|
| W1 — CPU quant and architecture coverage | `Q4_K`/`Q5_K`/`Q6_K` dequantisation and GEMV in `tensor-math`; an `arch_def`-style table in `ai-engine` for qwen2/qwen3 (NeoX RoPE, QK-norm, qkv bias) and later gemma; a test that pins RoPE layout per family. | The owner wants a published `Q4_K_M` model served by `/bin/ai`. |
| W2 — Exactness harness | A double-precision reference forward as the oracle; bit-identical output across thread counts and batch sizes; golden files per ISA; A/B runs of the same engine under the same configuration. | Starts together with W1 or W3. |
| W3 — Vulkan compute operators | Port the EwokOS `*.comp` set to GLSL 450 with push constants and compile it to SPIR-V for the `ai` service on `mesa-anv`; compare with infr and the llama.cpp Vulkan backend on the same Intel machine. | ADR-0033 G2 runs a Vulkan compute dispatch on hardware. |
| W4 — OS-level weight path | Map weights with large pages; load the model as a boot or Grant module instead of reading it through the VFS. Measure first: llm.asm reports only about 5% from removing the OS. | A profile shows TLB or VFS cost in the decode step. |
| W5 — MoE serving | Router and expert dispatch in `ai-engine` (top-k with shared expert); experts kept as mapped GGUF slices; an expert placement tier in RAM with "kept by worth" eviction; group-by-expert batching across requests. Later: an NVMe tier with deep-queue reads through the NVMe driver Cell and next-layer prefetch. On an iGPU, RAM is also the GPU's memory, so there are two tiers (RAM, NVMe) instead of three. The CPU/iGPU split per token (Keyhole) belongs to W3. | The owner picks a target MoE model and machine RAM size; W1 is done (K-quants). |

### 4. Licence handling

- Code from an MIT or Apache-2.0 source may be adapted. The adapted file carries the origin's copyright and SPDX line, the change is stated, and `NOTICE` gets an entry. Apache-2.0 also requires keeping the upstream `NOTICE` text, if there is one.
- Translating C into Rust still makes a derivative work. A Rust port of a kernel therefore needs the same attribution (ADR-0030: rewriting does not remove obligations).
- Adapted code lives in its own files under the Cell or library that uses it. It is not merged into existing MPL-2.0 files.
- Copyleft, unlicensed and closed sources are read for ideas and numbers only. Any exception goes through the ADR-0030 leaf process.

## Considered options

| Option | Outcome | Reason |
|---|---|---|
| Port the EwokOS `llm` engine and KUDA as a C Tier-2 Cell | Rejected | KUDA breaks ADR-0033 §3. The engine duplicates `ai-engine`, and its GPU path assumes physical-address DMA. |
| Replace `ai-engine` with an external C engine (gwenedeg or bitnet.c) as a Tier-2 Cell | Not chosen now | Faster coverage, but the Rust engine and its zero-copy, `forbid(unsafe)` path are already shipped (Spec 24 §4.1, Phase 2). An external engine may still serve as a test oracle under W2. |
| Record nothing and survey again when the work starts | Rejected | Owner request. The field moves quickly, and several useful sources are young single-maintainer repositories that may disappear (picolm was archived within weeks). |
| **Keep a reference list with deferred, trigger-gated work items** | **Chosen** | Costs nothing now and leaves ADR-0033 and Spec 24 unchanged. |

## Consequences

- Nothing is implemented, vendored or scheduled by this ADR. W1–W5 each need a plan under `.agents/`. W3 also needs the ADR-0033 Intel WIP slot.
- The list is a 2026-12-10 snapshot. Before a work item starts, re-check each source's licence and activity, and note any change here as an amendment.
- Most surveyed repositories are under a year old and have one maintainer. Treat them as design references, not dependencies.
