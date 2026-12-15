use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::env;
use std::fs;
use std::process;

#[derive(Deserialize, Clone)]
struct InputData {
    #[serde(default)]
    settings: Settings,
    stocks: Vec<InputStock>,
    parts: Vec<InputPart>,
}

#[derive(Deserialize, Default, Clone)]
struct Settings {
    #[serde(default)]
    kerf: f64,
    #[serde(default)]
    trim: f64,
    #[serde(default = "default_min_offcut")]
    min_offcut_length: f64,
}

fn default_min_offcut() -> f64 {
    300.0
}

fn default_cost() -> f64 {
    1.0
}

#[derive(Deserialize, Clone)]
struct InputStock {
    id: String,
    length: f64,
    #[serde(default)]
    quantity: Option<usize>,
    #[serde(default = "default_cost")]
    cost: f64,
}

#[derive(Deserialize, Clone)]
struct InputPart {
    id: String,
    length: f64,
    quantity: usize,
}

#[derive(Serialize)]
struct OutputData {
    status: String,
    stocks_used: usize,
    utilization_percent: f64,
    trim: f64,
    kerf: f64,
    unplaced_parts: Vec<UnplacedPart>,
    offcuts: Vec<OffcutItem>,
    layouts: Vec<StockLayout>,
}

#[derive(Serialize)]
struct UnplacedPart {
    part_id: String,
    length: f64,
    quantity: usize,
}

#[derive(Serialize)]
struct OffcutItem {
    stock_index: usize,
    stock_id: String,
    start: f64,
    length: f64,
}

#[derive(Serialize)]
struct StockLayout {
    stock_index: usize,
    stock_id: String,
    length: f64,
    cuts: Vec<CutPlacement>,
    remainder_length: f64,
}

#[derive(Serialize)]
struct CutPlacement {
    part_id: String,
    start: f64,
    length: f64,
}

#[derive(Clone)]
struct Piece {
    id: String,
    length: f64,
}

#[derive(Clone)]
struct OpenBin {
    stock_id: String,
    full_length: f64,
    cost: f64,
    used_length: f64,
    pieces: Vec<Piece>,
}

fn main() {
    let args: Vec<String> = env::args().collect();
    let input_path = args.get(1).map(|s| s.as_str()).unwrap_or("input.json");
    let output_path = args.get(2).map(|s| s.as_str()).unwrap_or("output.json");

    let raw_json = fs::read_to_string(input_path).unwrap_or_else(|e| {
        eprintln!("Не удалось прочитать {}: {}", input_path, e);
        process::exit(1);
    });

    let input: InputData = serde_json::from_str(&raw_json).unwrap_or_else(|e| {
        eprintln!("Ошибка JSON: {}", e);
        process::exit(1);
    });

    let kerf = input.settings.kerf.max(0.0);
    let trim = input.settings.trim.max(0.0);

    // Разворачиваем детали в плоский список и сортируем по убыванию длины (FFD)
    let mut pieces: Vec<Piece> = Vec::new();
    for p in &input.parts {
        if p.length > 0.0 && p.quantity > 0 {
            for _ in 0..p.quantity {
                pieces.push(Piece {
                    id: p.id.clone(),
                    length: p.length,
                });
            }
        }
    }
    pieces.sort_by(|a, b| b.length.partial_cmp(&a.length).unwrap());

    // Доступные типы заготовок (сортируем по удельной стоимости)
    let mut stock_types = input.stocks.clone();
    stock_types.sort_by(|a, b| {
        let rate_a = a.cost / a.length.max(1.0);
        let rate_b = b.cost / b.length.max(1.0);
        rate_a.partial_cmp(&rate_b).unwrap()
    });

    let mut used_counts: HashMap<String, usize> = HashMap::new();
    let mut bins: Vec<OpenBin> = Vec::new();
    let mut unplaced_map: HashMap<(String, u64), usize> = HashMap::new();

    for piece in pieces {
        // 1. Ищем уже открытый хлыст с минимальным остатком после укладки (Best-Fit)
        let mut best_bin_idx: Option<usize> = None;
        let mut best_rem = f64::MAX;

        for (idx, bin) in bins.iter().enumerate() {
            let usable = (bin.full_length - trim * 2.0).max(0.0);
            let add_len = if bin.pieces.is_empty() {
                piece.length
            } else {
                kerf + piece.length
            };
            if bin.used_length + add_len <= usable + 1e-6 {
                let rem = usable - (bin.used_length + add_len);
                if rem < best_rem {
                    best_rem = rem;
                    best_bin_idx = Some(idx);
                }
            }
        }

        if let Some(idx) = best_bin_idx {
            let add_len = if bins[idx].pieces.is_empty() {
                piece.length
            } else {
                kerf + piece.length
            };
            bins[idx].used_length += add_len;
            bins[idx].pieces.push(piece);
            continue;
        }

        // 2. Открываем новый хлыст из доступных заготовок
        let mut chosen_stock: Option<&InputStock> = None;
        for st in &stock_types {
            let used = *used_counts.get(&st.id).unwrap_or(&0);
            if let Some(limit) = st.quantity {
                if limit > 0 && used >= limit {
                    continue;
                }
            }
            let usable = (st.length - trim * 2.0).max(0.0);
            if piece.length <= usable + 1e-6 {
                chosen_stock = Some(st);
                break;
            }
        }

        if let Some(st) = chosen_stock {
            *used_counts.entry(st.id.clone()).or_insert(0) += 1;
            bins.push(OpenBin {
                stock_id: st.id.clone(),
                full_length: st.length,
                cost: st.cost,
                used_length: piece.length,
                pieces: vec![piece],
            });
        } else {
            let key = (piece.id.clone(), piece.length.to_bits());
            *unplaced_map.entry(key).or_insert(0) += 1;
        }
    }

    // Формируем выходной JSON
    let mut total_stock_len = 0.0;
    let mut total_parts_len = 0.0;
    let mut layouts = Vec::new();
    let mut offcuts = Vec::new();

    for (idx, bin) in bins.iter().enumerate() {
        total_stock_len += bin.full_length;
        let mut cursor = trim;
        let mut cuts = Vec::new();

        for p in &bin.pieces {
            total_parts_len += p.length;
            cuts.push(CutPlacement {
                part_id: p.id.clone(),
                start: (cursor * 10.0).round() / 10.0,
                length: p.length,
            });
            cursor += p.length + kerf;
        }

        let last_end = if bin.pieces.is_empty() {
            trim
        } else {
            cursor - kerf
        };
        let end_limit = (bin.full_length - trim).max(last_end);
        let rem_len = ((end_limit - last_end) * 10.0).round() / 10.0;

        if rem_len >= input.settings.min_offcut_length {
            offcuts.push(OffcutItem {
                stock_index: idx,
                stock_id: bin.stock_id.clone(),
                start: (last_end * 10.0).round() / 10.0,
                length: rem_len,
            });
        }

        layouts.push(StockLayout {
            stock_index: idx,
            stock_id: bin.stock_id.clone(),
            length: bin.full_length,
            cuts,
            remainder_length: rem_len,
        });
    }

    let utilization_percent = if total_stock_len > 0.0 {
        ((total_parts_len / total_stock_len) * 1000.0).round() / 10.0
    } else {
        0.0
    };

    let mut unplaced_parts = Vec::new();
    for ((id, bits), qty) in unplaced_map {
        unplaced_parts.push(UnplacedPart {
            part_id: id,
            length: f64::from_bits(bits),
            quantity: qty,
        });
    }

    let status = if unplaced_parts.is_empty() {
        "ok".to_string()
    } else {
        "partial".to_string()
    };

    let output = OutputData {
        status,
        stocks_used: layouts.len(),
        utilization_percent,
        trim,
        kerf,
        unplaced_parts,
        offcuts,
        layouts,
    };

    let out_json = serde_json::to_string_pretty(&output).unwrap();
    fs::write(output_path, out_json).unwrap_or_else(|e| {
        eprintln!("Не удалось записать {}: {}", output_path, e);
        process::exit(1);
    });

    println!(
        "Готово! Хлыстов: {}, заполнение: {}%, файл: {}",
        output.stocks_used, output.utilization_percent, output_path
    );
}
