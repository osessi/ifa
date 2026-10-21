"""Classifieur du mot d'éveil : architecture « dnn » d'openWakeWord.

`Flatten` → `Linear(1536, d)` → `LayerNorm` → `ReLU` → `n_blocks` ×
(`Linear(d, d)`, `LayerNorm`, `ReLU`) → `Linear(d, 1)` → `Sigmoid`, dans l'ordre
du `Net` d'`openwakeword/train.py` (v0.6.0). Entrée `[B, 16, 96]` (fenêtre
d'embeddings), sortie `[B, 1]` (score 0..1). Seulement des opérations
supportées par MPS.
"""

from __future__ import annotations

from torch import Tensor, nn

from .features import EMB_DIM, WINDOW


class WakeNet(nn.Module):
    def __init__(self, layer_dim: int = 32, n_blocks: int = 1):
        super().__init__()
        if layer_dim <= 0 or n_blocks < 0:
            raise ValueError(f"WakeNet : layer_dim {layer_dim} > 0 et n_blocks {n_blocks} ≥ 0 exigés")
        layers: list[nn.Module] = [nn.Flatten(), nn.Linear(WINDOW * EMB_DIM, layer_dim), nn.LayerNorm(layer_dim), nn.ReLU()]
        for _ in range(n_blocks):
            layers += [nn.Linear(layer_dim, layer_dim), nn.LayerNorm(layer_dim), nn.ReLU()]
        layers += [nn.Linear(layer_dim, 1), nn.Sigmoid()]
        self.net = nn.Sequential(*layers)
        self.layer_dim = layer_dim
        self.n_blocks = n_blocks

    def forward(self, x: Tensor) -> Tensor:
        return self.net(x)
