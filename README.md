# Ifa

Agent IA de bureau, construit avec Tauri 2.

- **Noyau** : Rust (Tauri 2)
- **Cerveau** : sidecar Node/TypeScript
- **Interface** : React

## Prérequis

- Node.js 22 (voir `.nvmrc`) et pnpm 10
- Rust (toolchain stable, voir `rust-toolchain.toml`)

## Commandes

```sh
pnpm install
pnpm build
pnpm test
pnpm lint
cargo test --workspace
```

## Structure

- `apps/` : applications (cerveau, bureau)
- `packages/` : paquets partagés (protocole)
- `crates/` : crates Rust
