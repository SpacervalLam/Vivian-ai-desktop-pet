//! No WASI or imports. Each invocation gets fresh memory and fuel.
//! ABI: alloc(len) -> ptr, run(ptr,len) -> (output_ptr << 32) | output_len.
use super::*;
use base64::Engine as _;
use wasmi::{Config, Engine, Linker, Module, Store, StoreLimitsBuilder};
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Extension {
    #[serde(skip)]
    compiled: Arc<std::sync::OnceLock<R<(Engine, Module)>>>,
    code: String,
    sha256: String,
    vectors: Vec<[String; 2]>,
    #[serde(default)]
    binary: bool,
}
impl Extension {
    fn compile(&self) -> R<(Engine, Module)> {
        let bytes = STANDARD
            .decode(&self.code)
            .map_err(|_| "invalid wasm base64")?;
        if bytes.len() > 524288 || format!("{:x}", Sha256::digest(&bytes)) != self.sha256 {
            return Err("wasm digest mismatch".into());
        }
        let mut config = Config::default();
        config.consume_fuel(true);
        let engine = Engine::new(&config);
        let module = Module::new(&engine, &bytes[..]).map_err(|_| "invalid wasm")?;
        if module.imports().len() != 0 {
            return Err("protocol wasm imports forbidden".into());
        }
        Ok((engine, module))
    }
    fn execute(&self, bytes: &[u8]) -> R<Vec<u8>> {
        if bytes.len() > 8388608 {
            return Err("wasm input limit".into());
        }
        let (engine, module) = self
            .compiled
            .get_or_init(|| self.compile())
            .as_ref()
            .map_err(Clone::clone)?;
        let limits = StoreLimitsBuilder::new()
            .memory_size(16777216)
            .instances(1)
            .tables(1)
            .table_elements(4096)
            .memories(1)
            .build();
        let mut store = Store::new(engine, limits);
        store.limiter(|l| l);
        store.set_fuel(20_000_000).map_err(|_| "fuel")?;
        let instance = Linker::new(engine)
            .instantiate(&mut store, module)
            .and_then(|m| m.ensure_no_start(&mut store).map_err(Into::into))
            .map_err(|_| "invalid wasm instance")?;
        let mem = instance
            .get_memory(&store, "memory")
            .ok_or("missing wasm memory")?;
        let len = bytes.len() as i32;
        let ptr = instance
            .get_typed_func::<i32, i32>(&store, "alloc")
            .and_then(|f| f.call(&mut store, len))
            .map_err(|_| "wasm allocation failed")?;
        mem.write(&mut store, ptr as usize, bytes)
            .map_err(|_| "wasm input bounds")?;
        let packed = instance
            .get_typed_func::<(i32, i32), i64>(&store, "run")
            .and_then(|f| f.call(&mut store, (ptr, len)))
            .map_err(|_| "wasm trapped or exhausted fuel")? as u64;
        let n = packed as u32 as usize;
        if n > 8388608 {
            return Err("wasm output limit".into());
        }
        let mut out = vec![0; n];
        mem.read(&store, (packed >> 32) as usize, &mut out)
            .map_err(|_| "wasm output bounds")?;
        Ok(out)
    }
    pub(super) fn validate(&self) -> R<()> {
        if !(1..=8).contains(&self.vectors.len()) {
            return Err("missing wasm test vectors".into());
        }
        for [input, expected] in &self.vectors {
            let input = STANDARD.decode(input).map_err(|_| "invalid wasm vector")?;
            if STANDARD.encode(self.execute(&input)?) != *expected {
                return Err("wasm vector failed".into());
            }
        }
        Ok(())
    }
    pub(super) fn apply(&self, input: V) -> R<V> {
        if self.binary {
            let data = STANDARD
                .decode(string(&input)?)
                .map_err(|_| "expected base64")?;
            Ok(V::String(STANDARD.encode(self.execute(&data)?)))
        } else {
            serde_json::from_slice(
                &self.execute(&serde_json::to_vec(&input).map_err(|_| "wasm input")?)?,
            )
            .map_err(|_| "invalid wasm JSON output".into())
        }
    }
}
