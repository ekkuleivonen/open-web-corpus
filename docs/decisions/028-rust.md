---
id: 28
title: "The program is written in Rust"
status: decided
topics: [project]
summary: "Rust, because the main components are Rust libraries and it produces a single program. Test tooling may differ."
---

# 28. The program is written in Rust

The program is written in Rust. The components it builds on are Rust libraries: DataFusion for SQL, the Arrow and Parquet libraries for tables, and, for the planned network, [Iroh](082-iroh-transport.md) for connecting peers. Rust also produces a single program with nothing else to install, which is how volunteers run it. And because it reads whatever servers on the open web send back, a language that rules out whole classes of memory bugs matters.

The code is one Cargo workspace, with one crate (Rust's unit of code) per part in `crates/`. The `owc` crate is the program itself and stays thin. The other crates hold the parts and are tested on their own.

Test tooling does not have to match. The test server and the test world are in Python.
