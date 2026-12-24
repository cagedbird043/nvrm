use nv_bionic_native::{
    abi,
    rm::{Client, Error},
};

fn print_card(card: &abi::Card) {
    println!(
        "GPU {:04x}:{:02x}:{:02x}.{} vendor={:04x} device={:04x} minor={}",
        card.pci.domain,
        card.pci.bus,
        card.pci.slot,
        card.pci.function,
        card.pci.vendor,
        card.pci.device,
        card.minor
    );
}

fn run() -> Result<(), Error> {
    let mut args = std::env::args().skip(1);
    let arg = args.next();
    let mode = arg.as_deref();
    if args.next().is_some()
        || !matches!(
            mode,
            None | Some("--abi" | "--info" | "--gpu-map" | "--copy" | "--compute")
        )
    {
        return Err(Error::Contract(
            "usage: nv-native-check [--abi|--info|--gpu-map|--copy|--compute]\n  --info  Query driver ABI, GPUs and physical video engines without VRAM tests.".into(),
        ));
    }
    if mode == Some("--abi") {
        for (name, size) in abi::layouts() {
            println!("{name}\t{size}");
        }
        return Ok(());
    }
    let client = Client::open()?;
    println!(
        "native RM backend; running driver {}; libc={}",
        client.version,
        if cfg!(target_os = "android") {
            "bionic"
        } else {
            "host libc"
        }
    );
    println!(
        "ABI source={} reference={}",
        if client.version == client.compat.version() {
            "builtin"
        } else {
            "external"
        },
        client.compat.version()
    );
    let cards = client.cards()?;
    if cards.is_empty() {
        return Err(Error::Contract("no NVIDIA card returned by RM".into()));
    }
    if mode == Some("--info") {
        let mut failure = None;
        for card in cards {
            print_card(&card);
            let pci = card.pci;
            let path = format!(
                "/proc/driver/nvidia/gpus/{:04x}:{:02x}:{:02x}.{:x}/information",
                pci.domain, pci.bus, pci.slot, pci.function
            );
            if let Ok(info) = std::fs::read_to_string(path) {
                if let Some(model) = info.lines().find_map(|s| s.strip_prefix("Model:")) {
                    println!("  Model: {}", model.trim());
                }
            }
            match client.device(card).and_then(|device| device.video_engines()) {
                Ok(v) => println!("  NVDEC={:?} NVENC={:?}", v.nvdec, v.nvenc),
                Err(e) => {
                    eprintln!("  video engines unavailable: {e}");
                    failure = Some(e);
                }
            }
        }
        return failure.map_or(Ok(()), Err);
    }
    let card = cards[0];
    print_card(&card);
    let device = client.device(card)?;
    let classes = device.classes()?;
    println!(
        "RM device/subdevice created; {} supported classes",
        classes.len()
    );
    let memory = device.allocate_vram(65536)?;
    if mode == Some("--gpu-map") {
        let space = nv_bionic_native::gpu::AddressSpace::new(&device)?;
        let gpu = space.map(&memory)?;
        println!(
            "RM-managed GPU VA allocation/map succeeded: {:#x}",
            gpu.address()
        );
    }
    if mode == Some("--copy") {
        let words = nv_bionic_native::gpu::copy_check(&device)?;
        println!("GPU copy engine: {words} words copied correctly by hardware");
    }
    if mode == Some("--compute") {
        let words = nv_bionic_native::gpu::compute_check(&device)?;
        println!("GPU compute shader: {words} arithmetic results correct");
    }
    let mut mapping = memory.map()?;
    let words = mapping.check_pattern()?;
    println!("VRAM allocation + CPU mmap round trip: {words} words correct");
    let maps = std::fs::read_to_string("/proc/self/maps")
        .map_err(|e| Error::Io("read own loaded libraries", e))?;
    for line in maps
        .lines()
        .filter(|l| l.contains("libc.so") || l.contains("linker64"))
    {
        println!("runtime-map: {line}");
    }
    if maps.lines().any(|l| {
        l.contains("libnvidia-") || l.contains("libEGL_nvidia") || l.contains("libnvglibc")
    }) {
        return Err(Error::Contract(
            "unexpected proprietary userspace driver or glibc shim in process maps".into(),
        ));
    }
    drop(mapping);
    drop(memory);
    drop(device);
    drop(client);
    println!("PASS: requested native RM checks; no NVIDIA userspace blobs/shim loaded. Full Vulkan rendering remains unimplemented.");
    Ok(())
}
fn main() {
    if let Err(error) = run() {
        eprintln!("nv-native-check: {error}");
        std::process::exit(1);
    }
}
