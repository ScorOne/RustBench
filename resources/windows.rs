const EN_US: u16 = 0x0409;
const ICON_SIZES: [u8; 6] = [16, 24, 32, 48, 64, 128];

pub fn resource(version: &str) -> Result<Vec<u8>, &'static str> {
    let (numeric, suffix) = version.split_once('-').unwrap_or((version, ""));
    if version.len() > 80
        || (version.contains('-') && suffix.is_empty())
        || suffix.split('.').any(|part| {
            (!suffix.is_empty() && part.is_empty())
                || !part
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        })
    {
        return Err("expected MAJOR.MINOR.PATCH[-PRERELEASE]");
    }
    let parts: Vec<_> = numeric.split('.').collect();
    let &[major, minor, patch] = parts.as_slice() else {
        return Err("expected three numeric version components");
    };
    let parse = |text: &str| {
        if !text.bytes().all(|byte| byte.is_ascii_digit())
            || (text.len() > 1 && text.starts_with('0'))
        {
            return Err("invalid version component");
        }
        text.parse::<u16>()
            .map_err(|_| "version components must fit in 16 bits")
    };
    let ms = (u32::from(parse(major)?) << 16) | u32::from(parse(minor)?);
    let ls = u32::from(parse(patch)?) << 16;
    let fixed = [
        0xfeef_04bd,
        0x0001_0000,
        ms,
        ls,
        ms,
        ls,
        0x3f,
        if suffix.is_empty() { 0 } else { 2 },
        0x0004_0004,
        1,
        0,
        0,
        0,
    ];
    let fixed: Vec<_> = fixed.into_iter().flat_map(u32::to_le_bytes).collect();
    let strings = [
        ("CompanyName", "RustBench Project"),
        ("FileDescription", "Portable CPU and RAM Benchmarking Suite"),
        ("FileVersion", numeric),
        ("InternalName", "rustbench"),
        ("OriginalFilename", "rustbench.exe"),
        ("ProductName", "RustBench"),
        ("ProductVersion", version),
    ];
    let strings: Vec<_> = strings
        .into_iter()
        .map(|(key, value)| {
            let value = wide(value);
            version_block(key, 1, (value.len() / 2) as u16, &value, &[])
        })
        .collect();
    let table = version_block("040904B0", 1, 0, &[], &strings);
    let file = version_block("StringFileInfo", 1, 0, &[], &[table]);
    let translation = version_block("Translation", 0, 4, &[0x09, 0x04, 0xb0, 0x04], &[]);
    let vars = version_block("VarFileInfo", 1, 0, &[], &[translation]);
    let info = version_block(
        "VS_VERSION_INFO",
        0,
        fixed.len() as u16,
        &fixed,
        &[file, vars],
    );

    let mut res = Vec::new();
    entry(&mut res, 0, 0, 0, &[]);
    entry(&mut res, 16, 1, EN_US, &info);
    let mut group = vec![0, 0, 1, 0, ICON_SIZES.len() as u8, 0];
    for (index, size) in ICON_SIZES.into_iter().enumerate() {
        let icon = icon(size);
        let id = (index + 1) as u16;
        group.extend([size, size, 0, 0, 1, 0, 32, 0]);
        group.extend((icon.len() as u32).to_le_bytes());
        group.extend(id.to_le_bytes());
        entry(&mut res, 3, id, EN_US, &icon);
    }
    entry(&mut res, 14, 1, EN_US, &group);
    Ok(res)
}

fn wide(text: &str) -> Vec<u8> {
    text.encode_utf16()
        .chain([0])
        .flat_map(u16::to_le_bytes)
        .collect()
}

fn align(data: &mut Vec<u8>) {
    data.resize(data.len().next_multiple_of(4), 0);
}

fn version_block(key: &str, kind: u16, length: u16, value: &[u8], children: &[Vec<u8>]) -> Vec<u8> {
    let mut data = vec![0, 0];
    data.extend(length.to_le_bytes());
    data.extend(kind.to_le_bytes());
    data.extend(wide(key));
    align(&mut data);
    data.extend(value);
    for child in children {
        align(&mut data);
        data.extend(child);
    }
    let length = data.len() as u16;
    data[..2].copy_from_slice(&length.to_le_bytes());
    data
}

fn entry(res: &mut Vec<u8>, kind: u16, id: u16, language: u16, data: &[u8]) {
    res.extend((data.len() as u32).to_le_bytes());
    res.extend(32_u32.to_le_bytes());
    for word in [
        0xffff,
        kind,
        0xffff,
        id,
        0,
        0,
        if kind == 0 { 0 } else { 0x1030 },
        language,
    ] {
        res.extend(word.to_le_bytes());
    }
    res.extend([0; 8]);
    res.extend(data);
    align(res);
}

fn icon(size: u8) -> Vec<u8> {
    let size = usize::from(size);
    let mask_stride = size.div_ceil(32) * 4;
    let mut mask = vec![0_u8; mask_stride * size];
    let mut data = Vec::new();
    for word in [
        40_u32,
        size as u32,
        (size * 2) as u32,
        (32 << 16) | 1,
        0,
        (size * size * 4) as u32,
        0,
        0,
        0,
        0,
    ] {
        data.extend(word.to_le_bytes());
    }
    for row in 0..size {
        for col in 0..size {
            let mut channels = [0_u32; 4];
            for dy in [0.25, 0.75] {
                for dx in [0.25, 0.75] {
                    let x = (col as f64 + dx) * 64.0 / size as f64;
                    let y = ((size - 1 - row) as f64 + dy) * 64.0 / size as f64;
                    for (sum, value) in channels.iter_mut().zip(pixel(x, y)) {
                        *sum += u32::from(value);
                    }
                }
            }
            let alpha = channels[3];
            if alpha == 0 {
                mask[row * mask_stride + col / 8] |= 0x80 >> (col % 8);
            }
            data.extend(
                channels[..3]
                    .iter()
                    .map(|value| (value * 255 / alpha.max(1)) as u8),
            );
            data.push((alpha / 4) as u8);
        }
    }
    data.extend(mask);
    data
}

// Cyan processor and benchmark bars on a rounded, dark background. Colors are BGRA.
fn pixel(x: f64, y: f64) -> [u8; 4] {
    let rounded = (x - x.clamp(13.0, 51.0)).powi(2) + (y - y.clamp(13.0, 51.0)).powi(2);
    if rounded > 100.0 {
        return [0; 4];
    }
    let between = |value: f64, low, high| (low..=high).contains(&value);
    let chip = between(x, 17.0, 47.0) && between(y, 17.0, 47.0);
    let inner = between(x, 20.0, 44.0) && between(y, 20.0, 44.0);
    let pins = |along: f64, across: f64| {
        (between(across, 11.0, 18.0) || between(across, 46.0, 53.0))
            && [22.0, 32.0, 42.0]
                .into_iter()
                .any(|center| (along - center).abs() <= 1.5)
    };
    let bars = [(23.0, 33.0), (30.0, 28.0), (37.0, 23.0)];
    if bars
        .into_iter()
        .any(|(left, top)| between(x, left, left + 4.0) && between(y, top, 40.0))
    {
        [225, 251, 129, 255]
    } else if (chip && !inner) || pins(x, y) || pins(y, x) {
        [221, 202, 64, 255]
    } else if rounded > 74.0 {
        [98, 70, 28, 255]
    } else {
        [44, 30, 13, 255]
    }
}
