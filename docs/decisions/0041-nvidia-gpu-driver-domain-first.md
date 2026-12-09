# ADR-0041 — NVIDIA GPUs: a Linux driver domain first, NVK as the long-term native path, 2% budget

**Date:** 2026-12-10
**Status:** Accepted for direction. Owner decision of 2026-12-10:
- NVIDIA goes through a driver domain first; NVK is the long-term native path; the budget is 2%.
- "Có thể xem xét chạy qua máy ảo trước cho mọi loại thiết bị rồi viết code riêng sau để so sánh hiệu năng."

**Decider:** Cellos maintainer (owner).
**Implementation authority:** direction only. The work queues under the Intel single-WIP rule. It needs its own plan, the CELL-CONTRACT-0024 handoffs, and Law-1 CP1/CP2 for every ABI addition. No hardware purchase is approved.
**Settles:** [ADR-0033](0033-x86-intel-igpu-native-compute.md) §7, the NVIDIA bullet. It amends the [ADR-0022](0022-intel-x86-64-c2c-only-direction.md) 2026-11-04 amendment, which parked NVIDIA, for direction only.
**Related:** [ADR-0017](0017-dual-browser-strategy-ocel-and-tier3-chrome.md), [ADR-0030](0030-license-model-and-copyleft-boundary.md), [ADR-0037](0037-chrome-guest-gpu-path.md), [ADR-0040](0040-llm-inference-reference-sources.md), [Spec 24](../specs/24-ai-inference-architecture.md) §2.1

## Context

- NVIDIA GPUs are the most common accelerator for local inference.
- On Linux, both of NVIDIA's userspaces are closed and bind to NVIDIA's own kernel driver ABI:
  - CUDA (`libcuda`);
  - NVIDIA's Vulkan driver.

  On Cellos, every API therefore needs a Cellos-side NVIDIA driver first, whether it is Vulkan, CUDA, or a CUDA-shaped clone.
- The native path is NVK, Mesa's Vulkan driver for NVIDIA (MIT), over a driver Cell. It costs the most of any vendor:
  - NVK speaks the nouveau uAPI, while the nouveau kernel driver is GPL-2.0 and cannot be copied (ADR-0030);
  - NVIDIA's open-gpu-kernel-modules (MIT/GPL dual) implement NVIDIA's own RM interface, not nouveau's;
  - it needs GSP firmware.

  It is also slower: NVK trails NVIDIA's Vulkan driver, which itself trails CUDA. llama.cpp on an RTX 5090, as reported by the scoreboard cited [here](https://llmrequirements.com/cuda-vs-vulkan-llama-cpp), measured CUDA about 36% faster on prompt processing and about 10% faster on decode.
- Published measurements of GPU passthrough into a VM:

  | Source | Setup | VM vs bare metal |
  |---|---|---|
  | [Pextra, 2026-07](https://pextra.cloud/articles/gpu-passthrough-performance) | QEMU/KVM + VFIO, 2× V100S, llama.cpp CUDA, Llama 3 70B | pp512 −1.3%, tg128 −1.4%, gpu_burn −0.8%, host↔device bandwidth −0.8 to −1.6% |
  | Walters et al., IEEE Cloud 2014 | KVM / Xen / ESXi / LXC, CUDA and OpenCL | KVM 98–100%, ESXi 96–99% |
  | [Azure, 2026-11-13](https://techcommunity.microsoft.com/blog/azurehighperformancecomputingblog/azure-vms-deliver-inference-performance-in-line-with-industry-benchmarks/4573039) | ND GB200 v6 VM vs matched bare metal, 264 comparisons | throughput and decode at parity (vendor claim) |
  | [AWS Nitro, 2021](https://aws.amazon.com/blogs/hpc/bare-metal-performance-with-the-aws-nitro-system/) | c5n VM vs c5n.metal, CPU HPC | within 1% (vendor claim); P5/P6 GPU instances are sold as VMs |
  | [MDPI Computers 15(8):483, 2026](https://www.mdpi.com/2073-431X/15/8/483) | six platforms, RTX 4500 Ada, vLLM, small model | within 2% (non-saturating regime only) |

  These losses are small because, with passthrough, the guest driver talks to the device directly. Large losses come from other designs: emulated or paravirtual GPUs (virtio-gpu, as in ADR-0037), API forwarding of every CUDA or Vulkan call, TCG, or a hypervisor without interrupt remapping, large EPT pages, vCPU pinning or large BARs.
- Cellos already runs Linux guests (the ADR-0017 Chrome guest). PCI device assignment to a guest does not exist yet. Intel guest execution (VMX P09, `.agents/260711-1917-tier3b-x86-vtx/`) and VT-d multi-unit/RMRR/interrupt remapping (breadth phase 12, `.agents/261103-2218-x86-platform-breadth/`) are not complete.

## Decision

1. **The NVIDIA route is a Linux driver domain first.**
   - A Linux guest owns the NVIDIA GPU through VT-d passthrough and runs NVIDIA's driver with CUDA.
   - Inside the guest, an inference server (for example llama.cpp with CUDA) serves the Cellos `ai` service. Inference requests and token streams cross the VM boundary, never individual CUDA or Vulkan calls.
   - The same domain image can carry ROCm or Level Zero for AMD or Intel cards that have no native Cell yet.
2. **The ranking boundary is the `ai` service, not a GPU API.**
   - Applications keep using `AiClient` (`service::AI`). The domain is one more backend behind Spec 24's `DeviceTarget::Gpu`.
   - No new GPU API is added (ADR-0033 §3 holds).
   - Any new Cellos-side wire between the `ai` service and the domain is a Law-1 item.
3. **The 2% budget.**
   - **Metrics:** pp512 and tg128 throughput, and median time to first token.
   - **Method:**
     - the same machine, GPU, model file and inference build throughout;
     - at least five runs per configuration; compare medians.
   - **Configurations:**
     - (a) Linux on bare metal;
     - (b) Linux under KVM with passthrough, the industry reference;
     - (c) the Linux guest on the Cellos hypervisor with passthrough.
   - **Admission:** the domain is admitted as an accelerated backend only if (c) loses at most 2% against (a) on every metric. (b) separates the cost of virtualization in general from the cost of the Cellos hypervisor.
   - **On a miss:** the gap is hypervisor work: posted interrupts, 2 MiB/1 GiB EPT pages, vCPU pinning, MSI-X delivery, BAR mapping. No document may claim GPU acceleration for that machine until the budget passes.
4. **NVK is the long-term native path.**
   - It is a driver Cell serving the nouveau uAPI, written clean-room, with NVK as a Tier-2 Cell (the `mesa-anv` pattern) and GSP firmware pinned like GuC in ADR-0033 §5.
   - It starts only after the domain passes the budget on a target machine and the owner orders the slice.
   - It becomes the default for a machine when it is within 2% of the domain on the same metrics and passes the exactness gates. Otherwise the domain stays the default and NVK stays selectable.
   - Before work starts, verify the licence of the uAPI headers (`nouveau_drm.h`). Nova (Rust, GPL-2.0) is a source of ideas only.
5. **Driver domain first for other new device classes (direction).**
   - A new device class with no native Cell may enter through a driver domain first.
   - The native Cell is written later and measured against the domain on that class's own benchmark, under the same 2% rule as item 4.
   - **Excluded:**
     - devices needed to boot or to reach the console (boot storage, the interrupt controller, the timer);
     - devices on the real-time path for robotics (Spec 24 §4.3);
     - anything without a working IOMMU (DMA isolation stays `Required`).
   - **Admission per class:** each class is admitted by its own plan. The domain must reach Cellos through an existing Cellos service or a standard virtio device; any new wire is a Law-1 item.
   - **Intel iGPU:** ADR-0033's native order stands, because G1 is done and the work is underway. A domain for it may be built later as the comparison baseline.
6. **Licensing.**
   - The guest is a separate work, so GPL and proprietary code inside it does not combine with the Cellos SAS (ADR-0030).
   - NVIDIA's proprietary userspace and the CUDA toolkit are not redistributed in Cellos images until a licence review approves it. Until then, the guest-image builder installs them from NVIDIA's packages when the image is built on the user's side.
   - The open kernel modules (MIT/GPL) and the GSP firmware from linux-firmware follow their own notices.

## Considered options

| Option | Outcome | Reason |
|---|---|---|
| Native NVK first | Deferred (item 4) | Largest driver effort of any vendor. NVK performance is below NVIDIA's own stacks. NVIDIA would stay unusable for longest. |
| CUDA-shaped Cellos API with a Cellos NVIDIA driver | Rejected | Still needs the whole native driver. It cannot run NVIDIA's libraries (cuBLAS and friends), and it adds an API, against ADR-0033 §3. |
| Emulate the Linux driver ABI inside Cellos to run `libcuda` natively | Rejected | Needs Linux syscall, ioctl and glibc compatibility, a port of NVIDIA's kernel glue, and a licence review of closed binaries in the SAS. |
| Forward CUDA or Vulkan calls from Cellos to a guest or host | Rejected | Every kernel launch pays a round trip, which is the large-overhead case above. |
| Remote inference server (C2C or network) only | Kept as a fallback | No device work, but not on-device; Hypha already has this fallback. |
| **Driver domain first, NVK later, 2% budget** | **Chosen** | Full CUDA performance within the published 0–2% passthrough cost. It reuses the guest work, keeps one application API, and gives the native path a measured baseline. |

## Consequences

- **Prerequisites:** NVIDIA support depends on VMX P09 guest execution, breadth phase 12, and a new PCI device-assignment slice (guest BAR and MSI-X mapping, IOMMU domain per guest, reset on guest death). None is scheduled by this ADR.
- **Cost:** the guest takes memory for Linux and the driver, and a few seconds to boot. These are fixed costs, not per-token costs.
- **Trust:** the domain is trusted with the GPU and with the prompts it serves. Its replies stay untrusted input (`docs/security-model.md`, Hypha). The IOMMU keeps its DMA away from Cellos memory.
- **Evidence:** benchmark records keep all three configurations, with exact driver, CUDA, model and build versions. An unfavourable result is reported.
