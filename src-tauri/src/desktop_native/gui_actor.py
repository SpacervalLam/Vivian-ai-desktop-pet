"""Vivian offline GUI-Actor inference. Private, length-delimited RGBA input on stdin."""
import hashlib
import json
import math
import os
import sys
import time
from pathlib import Path

os.environ.update(HF_HUB_OFFLINE="1", TRANSFORMERS_OFFLINE="1", HF_HUB_DISABLE_TELEMETRY="1",
                  TOKENIZERS_PARALLELISM="false")
import torch
from torch import nn
from PIL import Image
from safetensors import safe_open
from transformers import AutoProcessor, Qwen2VLConfig, Qwen2VLModel
from transformers.modeling_utils import no_init_weights
from transformers.utils import logging

logging.set_verbosity_error()


class Pointer(nn.Module):
    """Microsoft GUI-Actor multipatch checkpoint layout. No text generation."""
    def __init__(self, dim):
        super().__init__()
        self.self_attention = nn.MultiheadAttention(dim, 8, batch_first=True)
        self.layer_norm = nn.LayerNorm(dim)
        def projection():
            return nn.Sequential(nn.Linear(dim, dim), nn.GELU(), nn.Linear(dim, dim))
        self.projection_enc = projection()
        self.projection_dec = projection()

    def forward(self, patches, query):
        context = self.self_attention(patches, patches, patches, need_weights=False)[0]
        keys = self.projection_enc(self.layer_norm(context + patches))
        return (keys @ self.projection_dec(query)) / math.sqrt(keys.size(-1))


def peak(scores, width, height):
    # Reject diffuse maps and two similarly strong, spatially separated modes.
    if not torch.isfinite(scores).all() or scores.numel() < 6:
        return None
    rows, cols = scores.shape
    p = scores.flatten().softmax(0).reshape(rows, cols)
    top = p.max().item()
    y, x = divmod(int(p.argmax()), cols)
    active = p >= top * 0.22
    todo = [(x, y)]
    component = []
    while todo:
        i, j = todo.pop()
        if 0 <= i < cols and 0 <= j < rows and active[j, i]:
            active[j, i] = False
            component.append((i, j, p[j, i].item()))
            todo.extend(((i-1, j), (i+1, j), (i, j-1), (i, j+1)))
    mass = sum(v for _, _, v in component)
    # Require a majority of the entire attention map on one connected mode.
    # This measures spatial concentration only, never probability of presence.
    if mass < 0.70 or len(component) * 3 > p.numel() or (p[active] > top * 0.68).any():
        return None
    cx = sum((i + 0.5) * v for i, _, v in component) / mass
    cy = sum((j + 0.5) * v for _, j, v in component) / mass
    # Avoid a centroid inside a gap between patches.
    if not any(int(cx) == i and int(cy) == j for i, j, _ in component):
        cx, cy = x + 0.5, y + 0.5
    return (int(width * cx / cols), int(height * cy / rows), min(mass, 1.0))


class Locator:
    def __init__(self, folder):
        preferred = os.environ.get("VIVIAN_GUI_DEVICE", "auto").lower()
        if preferred not in ("auto", "cpu", "cuda"):
            raise ValueError("device")
        gpu = preferred != "cpu" and torch.cuda.is_available()
        if preferred == "cuda" and not gpu:
            raise RuntimeError("CUDA unavailable")
        if gpu and torch.cuda.mem_get_info()[0] < 5_350_000_000:
            raise MemoryError("GPU busy")
        self.device = "cuda" if gpu else "cpu"
        if not gpu:
            torch.set_num_threads(min(8, os.cpu_count() or 1))
        dtype = (torch.bfloat16 if torch.cuda.is_bf16_supported() else torch.float16) if gpu else torch.float32
        self.processor = AutoProcessor.from_pretrained(folder, local_files_only=True, trust_remote_code=False,
                                                       use_fast=False)
        config = Qwen2VLConfig.from_pretrained(folder, local_files_only=True)
        with torch.device(self.device), no_init_weights():
            self.net = Qwen2VLModel._from_config(config, dtype=dtype, attn_implementation="sdpa").eval()
            self.pointer = Pointer(config.text_config.hidden_size).eval()
        # Avoid Windows torch storage slicing on a mapping larger than 4 GiB.
        # Copy one parameter at a time directly into the final device allocation.
        params = {name.replace("language_model.", "model.", 1): p for name, p in self.net.named_parameters()}
        params.update({"multi_patch_pointer_head." + name: p for name, p in self.pointer.named_parameters()})
        with safe_open(folder / "model.safetensors", framework="pt", backend="pread") as ckpt, torch.no_grad():
            if params.keys() != set(ckpt.keys()):
                raise ValueError("Incompatible GUI-Actor checkpoint")
            for name, param in params.items():
                tensor = ckpt.get_tensor(name)
                if tensor.shape != param.shape:
                    raise ValueError("Unexpected GUI-Actor tensor shape")
                param.copy_(tensor)

    @torch.inference_mode()
    def predict(self, image, target):
        # Ask for the trained pointer token. A hook captures the exact merged
        # visual patches used by the transformer in this same forward pass.
        prompt = ("<|im_start|>system\nYou are a GUI agent. Locate the element described by the user "
                  "in the screenshot. Use the special pointer token in a PyAutoGUI click action."
                  "<|im_end|>\n<|im_start|>user\n<|vision_start|><|image_pad|><|vision_end|>"
                  + target + "<|im_end|>\n<|im_start|>assistant<|recipient|>os\n"
                  "pyautogui.click(<|pointer_start|><|pointer_pad|>")
        scale = 672 / max(image.size)
        size = tuple(max(56, round(d * scale / 28) * 28) for d in image.size)
        inputs = self.processor(text=[prompt], images=[image.resize(size, Image.Resampling.BICUBIC)],
                                return_tensors="pt").to(self.device)
        if inputs.input_ids[0, -1].item() != self.net.config.pointer_pad_token_id:
            raise ValueError("Invalid GUI-Actor tokenizer")
        rows, cols = (inputs.image_grid_thw[0, 1:] // 2).tolist()
        patches = []
        hook = self.net.visual.register_forward_hook(lambda _m, _args, out: patches.append(out))
        try:
            query = self.net(**inputs, use_cache=False).last_hidden_state[0, -1]
        finally:
            hook.remove()
        scores = self.pointer(patches[0].float(), query.float()).reshape(rows, cols)
        return peak(scores.cpu(), *image.size)

    def locate(self, image, target):
        point = self.predict(image, target)
        if not point:
            return {"reason": "weak_or_ambiguous"}
        x, y, score = point
        passes = 1
        if max(image.size) > 720:
            w, h = min(image.width, 560), min(image.height, 560)
            left = min(max(x - w // 2, 0), image.width - w)
            top = min(max(y - h // 2, 0), image.height - h)
            fine = self.predict(image.crop((left, top, left + w, top + h)), target)
            if not fine or math.hypot(left + fine[0] - x, top + fine[1] - y) > max(48, max(image.size) * 0.065):
                return {"reason": "refinement_disagrees"}
            x, y, score = left + fine[0], top + fine[1], min(score, fine[2])
            passes = 2
        return dict(x=x, y=y, score=round(score, 4), passes=passes)


def main():
    stream = sys.stdin.buffer
    # Announce readiness before Vivian takes the first (time-sensitive) frame.
    try:
        model = Locator(Path(sys.argv[1]))
    except (MemoryError, torch.OutOfMemoryError):
        print('{"reason":"insufficient_memory"}', flush=True)
        return
    except Exception as error:
        print(json.dumps({"reason":"model_error", "kind":type(error).__name__}), flush=True)
        return
    print('{"ready":true}', flush=True)
    previous = None
    while line := stream.readline(4096):
        header = json.loads(line)
        w, h, target = header["width"], header["height"], header["target"]
        if min(w, h) < 28 or w*h > 32_000_000 or "<|" in target or not 0 < len(target) <= 200:
            return
        frame = stream.read(w*h*4)
        if len(frame) != w*h*4:
            return
        start = time.monotonic()
        try:
            # The header binds the query, dimensions and opaque window/session scope.
            # Retain one digest and point only. Never extend the TTL on reuse.
            key = hashlib.sha256(line)
            key.update(frame)
            fingerprint = key.digest()
            reused = previous is not None and previous[0] == fingerprint and start < previous[1]
            if reused:
                answer = dict(previous[2], passes=0)
            else:
                previous = None
                image = Image.frombytes("RGBA", (w, h), frame).convert("RGB")
                answer = model.locate(image, target)
                del image
                if "x" in answer:
                    previous = (fingerprint, time.monotonic()+10, answer.copy())
            answer.update(device=model.device, reused=reused, model_ms=int(1000*(time.monotonic()-start)))
        except (MemoryError, torch.OutOfMemoryError):
            print('{"reason":"insufficient_memory"}', flush=True)
            return
        except Exception as error:
            print(json.dumps({"reason": "model_error", "kind": type(error).__name__}), flush=True)
            return
        del frame
        print(json.dumps(answer, allow_nan=False), flush=True)


if __name__ == "__main__":
    main()
