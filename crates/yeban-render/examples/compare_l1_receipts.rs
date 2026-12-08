//! # `MUST-GATE-002/003` 的**收据比较器**：两份读数 → 一个结构化判决

#[allow(dead_code)]
#[path = "support/l1_receipt.rs"]
mod l1_receipt;

use l1_receipt::{judge, parse, report};

const USAGE: &str = "用法: compare_l1_receipts <收据A> <收据B>";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() != 2 {
        eprintln!("error: 需要恰好两个收据路径, 收到 {}", args.len());
        eprintln!("{USAGE}");
        std::process::exit(2);
    }
    let receipt_a = match load(&args[0]) {
        Ok(receipt) => receipt,
        Err(message) => {
            eprintln!("error: {message}");
            std::process::exit(2);
        }
    };
    let receipt_b = match load(&args[1]) {
        Ok(receipt) => receipt,
        Err(message) => {
            eprintln!("error: {message}");
            std::process::exit(2);
        }
    };
    match judge(&receipt_a, &receipt_b) {
        Ok(judgement) => {
            print!("{}", report(&receipt_a, &receipt_b, &judgement));
            std::process::exit(judgement.verdict.exit_code());
        }
        Err(error) => {
            eprintln!("error: {error}");
            eprintln!("cannot-judge");
            std::process::exit(2);
        }
    }
}

fn load(path: &str) -> Result<l1_receipt::Receipt, String> {
    let text =
        std::fs::read_to_string(path).map_err(|error| format!("读取 {path} 失败: {error}"))?;
    parse(&text).map_err(|error| format!("{path}: {error}"))
}
