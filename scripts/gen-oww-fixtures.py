#!/usr/bin/env python3
"""Generates the openWakeWord parity fixtures of crates/ifa-voice/tests/fixtures.

Development tool only (nothing here ships with the app). Runs with the `tools/wakeword`
package and its `train` extra (torch, onnx, onnxruntime), and needs the pinned
`melspectrogram.onnx` / `embedding_model.onnx` of openWakeWord v0.5.1:

    cd tools/wakeword && uv run --extra train python ../../scripts/gen-oww-fixtures.py \
        --models <folder with the two feature models>

Writes, next to the WAV fixtures:

- `oww_golden_owner_ifa_cmd_1.json`: streamed embeddings of `owner_ifa_cmd_1.wav`
  (`python -m ifa_ww golden`, Task 4 reference semantics);
- `oww_tiny_classifier.onnx`: a `WakeNet(layer_dim=3, n_blocks=0)` with seeded random
  weights, exported by `ifa_ww.export` (same graph and `ifa.*` metadata as the real models,
  `ifa.model` "ifa", `ifa.threshold` 0.55; < 20 KB);
- `oww_test_no_meta.onnx`, `oww_test_bad_threshold.onnx`, `oww_test_bad_shape.onnx`: minimal
  graphs (mean then sigmoid, < 1 KB) that the runtime must refuse: no `ifa.*` metadata,
  `ifa.threshold` 1.5, input `[1, 16, 32]`;
- `oww_tiny_scores_owner_ifa_cmd_1.json`: per-chunk scores of that classifier over the
  stream (`evaluate.scores_from_embeddings`: primed window, 5 warm-up scores forced to 0).
"""

import argparse
import json
import sys
from pathlib import Path

import numpy as np

REPO = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(REPO / "tools" / "wakeword"))

import onnx  # noqa: E402
from onnx import TensorProto, helper  # noqa: E402
import onnxruntime as ort  # noqa: E402
import torch  # noqa: E402
from scipy.io import wavfile  # noqa: E402

from ifa_ww import evaluate, export, features  # noqa: E402
from ifa_ww.fetch import sha256_file  # noqa: E402
from ifa_ww.model import WakeNet  # noqa: E402

FIXTURES = REPO / "crates" / "ifa-voice" / "tests" / "fixtures"
WAV = "owner_ifa_cmd_1.wav"
SEED = 0x1FA
THRESHOLD = 0.55


def minimal_graph(meta: dict[str, str], dim: int = 96) -> onnx.ModelProto:
    """`x [1, 16, dim]` → mean → sigmoid → `score [1, 1]`, with metadata `meta`."""
    nodes = [
        helper.make_node("Flatten", ["x"], ["f"], axis=1),
        helper.make_node("ReduceMean", ["f"], ["m"], axes=[1], keepdims=1),
        helper.make_node("Sigmoid", ["m"], ["score"]),
    ]
    graph = helper.make_graph(
        nodes,
        "ifa_wake_test",
        [helper.make_tensor_value_info("x", TensorProto.FLOAT, [1, 16, dim])],
        [helper.make_tensor_value_info("score", TensorProto.FLOAT, [1, 1])],
    )
    model = helper.make_model(graph, opset_imports=[helper.make_opsetid("", export.OPSET)], producer_name="ifa_ww")
    model.ir_version = export.IR_VERSION
    helper.set_model_props(model, meta)
    onnx.checker.check_model(model, full_check=True)
    return model


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--models", required=True, type=Path, help="folder with melspectrogram.onnx and embedding_model.onnx")
    parser.add_argument("--out", default=FIXTURES, type=Path)
    args = parser.parse_args()

    embedder = features.Embedder.from_dir(args.models, 1)
    wav = FIXTURES / WAV
    features.golden(wav, args.out / "oww_golden_owner_ifa_cmd_1.json", embedder=embedder)

    torch.manual_seed(SEED)
    net = WakeNet(layer_dim=3, n_blocks=0).eval()
    meta = export.model_metadata("ifa", THRESHOLD, export._HERE / "datasets.json", "CC0-1.0")
    model = export._graph(net, meta)
    onnx_path = args.out / "oww_tiny_classifier.onnx"
    onnx.save(model, str(onnx_path))
    onnx.save(minimal_graph({}), str(args.out / "oww_test_no_meta.onnx"))
    onnx.save(minimal_graph({**meta, "ifa.threshold": "1.5"}), str(args.out / "oww_test_bad_threshold.onnx"))
    onnx.save(minimal_graph(meta, dim=32), str(args.out / "oww_test_bad_shape.onnx"))

    opts = ort.SessionOptions()
    opts.intra_op_num_threads = 1
    session = ort.InferenceSession(str(onnx_path), opts, providers=["CPUExecutionProvider"])

    def classify(x: np.ndarray) -> np.ndarray:
        return np.concatenate([session.run(None, {"x": w[None]})[0] for w in x])

    _, data = wavfile.read(wav)
    scores = evaluate.scores_from_embeddings(classify, embedder, embedder.stream(data))
    doc = {
        "sha256_wav": sha256_file(wav),
        "sha256_model": sha256_file(onnx_path),
        "warmup_chunks": evaluate.WARMUP_CHUNKS,
        "scores": [float(f"{v:.9g}") for v in scores.tolist()],
    }
    (args.out / "oww_tiny_scores_owner_ifa_cmd_1.json").write_text(json.dumps(doc) + "\n", encoding="utf-8")
    print(f"fixtures written to {args.out} ({len(scores)} chunks, scores {scores[5:].min():.4f}..{scores.max():.4f})")


if __name__ == "__main__":
    main()
