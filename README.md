# beichen-chatcolor

Independent Rust/WASM chat styling plugin for BeichenMC with `/chatcolor`-compatible commands, GUI, and YAML config (per-player colors, hex, rainbow presets, and group colors).

Target runtime: **BeichenMC `v0.3.0-mc26.4`** (`beichenmc:plugin` WIT / `wasm32-wasip2`).

## Build

```bash
rustup target add wasm32-wasip2
cargo build --release --target wasm32-wasip2
```

Output component: `target/wasm32-wasip2/release/chatcolor.wasm`

## Interoperability Notice

This is an independent Rust implementation built for BeichenMC. No upstream source code is copied or bundled. It is not affiliated with or endorsed by upstream chat-color plugin projects or their authors.

## License

MIT License (see `LICENSE`).
