#!/usr/bin/env python3
"""Build the Cohere Transcribe 2.0 Nano package for Utter's catalog, `cohere-nano`
(speech.md, "Cohere Transcribe"): exported to the ONNX layout sherpa-onnx's Cohere recognizer
reads, weights quantized to int8, packed as one folder in a .tar.bz2.

encoder: mel (1, 128, T) -> n_layer_cross_k, n_layer_cross_v (layers, 1, S, heads*head_dim),
         the cross-attention keys (QK-normed) and values, computed once per piece.
decoder: tokens (1, n), in_n_layer_self_{k,v}_cache (layers, 1, kv_heads, MAX_SEQ, head_dim),
         n_layer_cross_{k,v}, offset () -> logits (1, n, vocab), out_n_layer_self_{k,v}_cache.
The encoder's metadata says model_type "cohere-transcribe-2.0", which our sherpa-onnx patch
reads as Cohere 2.0 (grouped-query attention, the 6-token prompt).

    uv venv && uv pip install torch onnx onnxruntime onnxscript sentencepiece \
        "transformers[torch,audio] @ https://github.com/huggingface/transformers/archive/a54d2f9c748ba2b1858e3fb72b3962fd9a8b788c.zip"
    .venv/bin/python tools/cohere_transcribe.py --work /tmp/cohere --package /tmp/cohere \
        --repo CohereLabs/cohere-transcribe-2.0-nano --name cohere-transcribe-2.0-nano-int8-2026-12-09

The full model's int8 encoder is over ONNX's 2 GB limit for one file, so its weights go in
encoder.int8.weights beside it (sherpa-onnx opens the model by path, which finds them).

The export is not byte-for-byte repeatable: a new package needs its size and SHA-256 put in
the catalog (crates/utter-engines/src/models.rs). Install one with
`cargo run -p utter-engines --example download -- <id> <models folder> <package>`.
"""


import argparse
import hashlib
import json
import os
import shutil
import subprocess
from pathlib import Path

import onnx
import torch
import torch.nn as nn
import torch.nn.functional as F
from huggingface_hub import snapshot_download
from transformers import AutoModelForSpeechSeq2Seq
from transformers.models.cohere_asr_v2.modeling_cohere_asr_v2 import apply_rotary_pos_emb

MAX_SEQ = 1024


class Encoder(nn.Module):
    def __init__(self, model):
        super().__init__()
        m = model.model
        self.encoder = m.encoder
        self.proj = m.multi_modal_projector
        self.layers = m.decoder.layers
        self.heads = m.decoder.config.num_attention_heads
        self.head_dim = m.decoder.config.head_dim

    def forward(self, mel):
        x = self.encoder(mel.transpose(1, 2)).last_hidden_state
        x = self.proj(x)  # (1, S, 1024)
        b, s, _ = x.shape
        ks, vs = [], []
        for layer in self.layers:
            a = layer.encoder_attn
            k = a.k_norm(a.k_proj(x).view(b, s, self.heads, self.head_dim)).reshape(b, s, -1)
            ks.append(k)
            vs.append(a.v_proj(x))
        return torch.stack(ks), torch.stack(vs)


class Decoder(nn.Module):
    def __init__(self, model):
        super().__init__()
        d = model.model.decoder
        self.embed = d.embed_tokens
        self.layers = d.layers
        self.norm = d.norm
        self.rotary = d.rotary_emb
        self.out = model.proj_out
        c = d.config
        self.heads = c.num_attention_heads
        self.kv_heads = c.num_key_value_heads
        self.head_dim = c.head_dim

    def forward(self, tokens, self_k, self_v, cross_k, cross_v, offset):
        b, n = tokens.shape
        h = self.embed(tokens)
        pos = (torch.arange(n, device=tokens.device) + offset).unsqueeze(0)
        cos, sin = self.rotary(h, pos)
        total = offset + n
        keys_pos = torch.arange(total, device=tokens.device).unsqueeze(0)
        mask = keys_pos > pos.transpose(0, 1)  # (n, total) True = hidden
        bias = torch.zeros(n, total, dtype=h.dtype).masked_fill(mask, float("-inf"))
        out_k, out_v = [], []
        groups = self.heads // self.kv_heads
        for i, layer in enumerate(self.layers):
            sa = layer.self_attn
            r = h
            x = layer.input_layernorm(h)
            q = sa.q_norm(sa.q_proj(x).view(b, n, self.heads, self.head_dim)).transpose(1, 2)
            k = sa.k_norm(sa.k_proj(x).view(b, n, self.kv_heads, self.head_dim)).transpose(1, 2)
            v = sa.v_proj(x).view(b, n, self.kv_heads, self.head_dim).transpose(1, 2)
            q, k = apply_rotary_pos_emb(q, k, cos, sin)
            ck = self_k[i].clone()
            cv = self_v[i].clone()
            ck[:, :, offset:total, :] = k
            cv[:, :, offset:total, :] = v
            out_k.append(ck)
            out_v.append(cv)
            kk = ck[:, :, :total, :].repeat_interleave(groups, dim=1)
            vv = cv[:, :, :total, :].repeat_interleave(groups, dim=1)
            a = F.scaled_dot_product_attention(q, kk, vv, attn_mask=bias, scale=sa.scaling)
            h = r + sa.o_proj(a.transpose(1, 2).reshape(b, n, -1))

            ca = layer.encoder_attn
            r = h
            x = layer.post_attention_layernorm(h)
            q = ca.q_norm(ca.q_proj(x).view(b, n, self.heads, self.head_dim)).transpose(1, 2)
            s = cross_k.shape[2]
            kk = cross_k[i].view(b, s, self.heads, self.head_dim).transpose(1, 2)
            vv = cross_v[i].view(b, s, self.heads, self.head_dim).transpose(1, 2)
            a = F.scaled_dot_product_attention(q, kk, vv, scale=ca.scaling)
            h = r + ca.o_proj(a.transpose(1, 2).reshape(b, n, -1))

            r = h
            h = r + layer.mlp(layer.final_layernorm(h))
        logits = self.out(self.norm(h))
        return logits, torch.stack(out_k), torch.stack(out_v)


def tokens_txt(src: Path, out: Path):
    tok = json.loads((src / "tokenizer.json").read_text(encoding="utf-8"))
    vocab = {i: t for t, i in tok["model"]["vocab"].items()} if isinstance(tok["model"]["vocab"], dict) \
        else {i: t for i, (t, _) in enumerate(tok["model"]["vocab"])}
    for a in tok.get("added_tokens", []):
        vocab[a["id"]] = a["content"]
    with out.open("w", encoding="utf-8") as f:
        for i in range(max(vocab) + 1):
            f.write(f"{vocab.get(i, f'<unused_{i}>')} {i}\n")


def export(out: Path, repo: str, revision: str | None) -> None:
    out.mkdir(parents=True, exist_ok=True)
    src = Path(snapshot_download(repo, revision=revision))
    model = AutoModelForSpeechSeq2Seq.from_pretrained(src, dtype=torch.float32).eval()
    tokens_txt(src, out / "tokens.txt")
    dc = model.model.decoder.config
    layers = dc.num_hidden_layers

    enc = out / "encoder.onnx"
    with torch.no_grad():
        torch.onnx.export(
            Encoder(model).eval(), (torch.randn(1, 128, 1000),), str(enc),
            input_names=["mel"], output_names=["n_layer_cross_k", "n_layer_cross_v"],
            dynamic_axes={"mel": {2: "T"}, "n_layer_cross_k": {2: "S"}, "n_layer_cross_v": {2: "S"}},
            opset_version=17, dynamo=False, external_data=True)
    m = onnx.load(str(enc), load_external_data=False)  # the weights stay in torch's files
    meta = {"model_type": "cohere-transcribe-2.0", "source": f"{repo}@{src.name}", "max_seq_len": str(MAX_SEQ)}
    for k, v in meta.items():
        e = m.metadata_props.add(); e.key = k; e.value = v
    onnx.save(m, str(enc))

    s = 125
    cache = torch.zeros(layers, 1, dc.num_key_value_heads, MAX_SEQ, dc.head_dim)
    cross = torch.zeros(layers, 1, s, dc.num_attention_heads * dc.head_dim)
    with torch.no_grad():
        torch.onnx.export(
            Decoder(model).eval(),
            (torch.zeros(1, 6, dtype=torch.int64), cache, cache.clone(), cross, cross.clone(),
             torch.tensor(0, dtype=torch.int64)),
            str(out / "decoder.onnx"),
            input_names=["tokens", "in_n_layer_self_k_cache", "in_n_layer_self_v_cache",
                         "n_layer_cross_k", "n_layer_cross_v", "offset"],
            output_names=["logits", "out_n_layer_self_k_cache", "out_n_layer_self_v_cache"],
            dynamic_axes={"tokens": {1: "n"}, "logits": {1: "n"},
                          "n_layer_cross_k": {2: "S"}, "n_layer_cross_v": {2: "S"}},
            opset_version=17, dynamo=False)
    print("exported to", out, "from", src.name)


def quantize(fp32: Path, out: Path) -> None:
    """int8 weights for every MatMul (dynamic quantization); the encoder keeps its metadata and,
    when over 2 GB, has its weights in encoder.int8.weights."""
    from onnxruntime.quantization import QuantType, quantize_dynamic

    out.mkdir(parents=True, exist_ok=True)
    for name in ("encoder", "decoder"):
        quantize_dynamic(str(fp32 / f"{name}.onnx"), str(out / f"{name}.int8.onnx"),
                         weight_type=QuantType.QInt8, op_types_to_quantize=["MatMul"],
                         use_external_data_format=True)
    m = onnx.load(str(out / "encoder.int8.onnx"))
    src = onnx.load(str(fp32 / "encoder.onnx"), load_external_data=False)
    have = {p.key for p in m.metadata_props}
    for p in src.metadata_props:
        if p.key not in have:
            e = m.metadata_props.add(); e.key, e.value = p.key, p.value
    big = sum(len(t.raw_data) for t in m.graph.initializer) > 1_800_000_000  # ByteSize fails past 2 GB
    onnx.save(m, str(out / "encoder.int8.onnx"), save_as_external_data=big,
              location="encoder.int8.weights", all_tensors_to_one_file=True)
    d = onnx.load(str(out / "decoder.int8.onnx"))
    onnx.save(d, str(out / "decoder.int8.onnx"))
    shutil.copy(fp32 / "tokens.txt", out / "tokens.txt")
    keep = {"encoder.int8.onnx", "decoder.int8.onnx", "tokens.txt"} | ({"encoder.int8.weights"} if big else set())
    for f in out.iterdir():
        if f.name not in keep:
            f.unlink()  # quantize_dynamic's own external data files, now folded in


def main():
    p = argparse.ArgumentParser()
    p.add_argument("--work", required=True, help="a folder for the full-precision export")
    p.add_argument("--package", required=True, help="the folder the .tar.bz2 goes in")
    p.add_argument("--repo", required=True, help="CohereLabs/cohere-transcribe-2.0[-nano]")
    p.add_argument("--name", required=True, help="the package's name, e.g. cohere-transcribe-2.0-int8-2026-12-09")
    p.add_argument("--revision", default=None, help="the Hugging Face revision (default: main)")
    a = p.parse_args()
    work, package = Path(a.work), Path(a.package)
    export(work / "fp32", a.repo, a.revision)
    quantize(work / "fp32", package / a.name)
    archive = package / f"{a.name}.tar.bz2"
    # No AppleDouble files: the installer wants one folder of model files.
    env = {**os.environ, "COPYFILE_DISABLE": "1"}
    subprocess.run(["tar", "-cjf", str(archive), "-C", str(package), a.name], check=True, env=env)
    digest = hashlib.sha256(archive.read_bytes()).hexdigest()
    print(f"{archive}: {archive.stat().st_size} bytes, SHA-256 {digest}")


if __name__ == "__main__":
    main()
