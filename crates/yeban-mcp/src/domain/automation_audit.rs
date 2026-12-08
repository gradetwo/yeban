//! **"自动化求值没有第二份实现"的机械审计**（`ADR-0001` **D46** 判据 ⑥）。

/// 模型层的**唯一求值入口**（下游必须调它）。
pub const UNIQUE_EVALUATION_ENTRY: &str = "automation_value_at";

/// "有人在读泳道值"的调用形状（合法与否取决于同一行有没有出现 [`UNIQUE_EVALUATION_ENTRY`]）。
pub const EVALUATION_CALL_NEEDLE: &str = "value_at(";

/// "有人在算插值"的调用形状。
pub const INTERPOLATION_NEEDLES: [&str; 2] = [".ease(", "interpolate"];

/// 一条违规。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Violation {
    /// 绕开唯一入口直接求值（`xxx.value_at(`）。
    SecondEvaluation,
    /// 自己插值（`.ease(` / `interpolate`）。
    SecondInterpolation,
}

impl Violation {
    /// 稳定的机器可读名（判据输出用）。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SecondEvaluation => "secondEvaluation",
            Self::SecondInterpolation => "secondInterpolation",
        }
    }

    /// 人话说明（判据失败信息里直接可用）。
    #[must_use]
    pub const fn message(self) -> &'static str {
        match self {
            Self::SecondEvaluation => "生产代码绕开唯一求值入口 `automation_value_at` 直接读泳道值",
            Self::SecondInterpolation => {
                "生产代码自己算插值（`ease` / `interpolate`）—— 自动化曲线因此有第二份口径"
            }
        }
    }
}

/// 取一份源码的**生产区**（`#[cfg(test)]` 属性**行**之前的全部内容）。
#[must_use]
pub fn production_region(text: &str) -> String {
    text.lines()
        .take_while(|line| !line.trim_start().starts_with("#[cfg(test)]"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// 去掉一行的**字符串字面量**与**行尾注释**，只留代码骨架。
#[must_use]
pub fn code_without_literals(line: &str) -> String {
    let chars: Vec<char> = line.chars().collect();
    let mut out: Vec<char> = chars.clone();
    let mut index = 0usize;
    while index < chars.len() {
        if chars[index] == '/' && chars.get(index + 1) == Some(&'/') {
            let mut cursor = index;
            while cursor < chars.len() && chars[cursor] != '\n' {
                out[cursor] = ' ';
                cursor += 1;
            }
            index = cursor;
            continue;
        }
        if chars[index] == '/' && chars.get(index + 1) == Some(&'*') {
            let mut cursor = index;
            out[cursor] = ' ';
            out[cursor + 1] = ' ';
            cursor += 2;
            while cursor < chars.len() {
                if chars[cursor] == '*' && chars.get(cursor + 1) == Some(&'/') {
                    out[cursor] = ' ';
                    out[cursor + 1] = ' ';
                    cursor += 2;
                    break;
                }
                if chars[cursor] != '\n' {
                    out[cursor] = ' ';
                }
                cursor += 1;
            }
            index = cursor;
            continue;
        }
        if chars[index] == '\'' {
            let (inner_start, inner_end) = if chars.get(index + 1) == Some(&'\\') {
                (index + 2, index + 3)
            } else {
                (index + 1, index + 2)
            };
            if chars.get(inner_end) == Some(&'\'') {
                for cell in out.iter_mut().take(inner_end).skip(inner_start) {
                    *cell = ' ';
                }
                index = inner_end + 1;
                continue;
            }
        }
        if chars[index] == '"' {
            let mut cursor = index + 1;
            while cursor < chars.len() {
                if chars[cursor] == '\\' {
                    out[cursor] = ' ';
                    if cursor + 1 < chars.len() {
                        out[cursor + 1] = ' ';
                    }
                    cursor += 2;
                    continue;
                }
                if chars[cursor] == '"' {
                    break;
                }
                out[cursor] = ' ';
                cursor += 1;
            }
            index = cursor + 1;
            continue;
        }
        index += 1;
    }
    out.into_iter().collect()
}

/// 扫描一批源码，返回违规清单（空 = 干净）。
#[must_use]
pub fn scan_second_automation_evaluations(sources: &[(String, String)]) -> Vec<String> {
    let mut violations = Vec::new();
    for (path, text) in sources {
        let production = production_region(text);
        for (lineno, line) in production.lines().enumerate() {
            let code = line.trim_start();
            if code.starts_with("//") {
                continue;
            }
            let skeleton = code_without_literals(line);
            let mut record = |violation: Violation| {
                violations.push(format!(
                    "{path}:{} [{}] {}: {}",
                    lineno + 1,
                    violation.as_str(),
                    violation.message(),
                    code
                ));
            };
            for needle in INTERPOLATION_NEEDLES {
                if skeleton.contains(needle) {
                    record(Violation::SecondInterpolation);
                }
            }
            if skeleton.contains(EVALUATION_CALL_NEEDLE)
                && !skeleton.contains(UNIQUE_EVALUATION_ENTRY)
            {
                record(Violation::SecondEvaluation);
            }
        }
    }
    violations
}
