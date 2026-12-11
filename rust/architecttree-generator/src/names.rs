//! Name conversions, the same as the template generators' filters.

/// `PathPlanner`, `pathPlanner`, `path_planner`, `path-planner`,
/// `PATH_PLANNER` and `Path Planner` as words: path, planner.
pub fn words(name: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut current = String::new();
    let chars: Vec<char> = name.chars().collect();
    for (i, &c) in chars.iter().enumerate() {
        if !c.is_alphanumeric() {
            if !current.is_empty() {
                words.push(std::mem::take(&mut current));
            }
            continue;
        }
        let boundary = c.is_uppercase()
            && !current.is_empty()
            && (chars[i - 1].is_lowercase()
                || chars[i - 1].is_ascii_digit()
                || chars.get(i + 1).is_some_and(|n| n.is_lowercase()));
        if boundary {
            words.push(std::mem::take(&mut current));
        }
        current.extend(c.to_lowercase());
    }
    if !current.is_empty() {
        words.push(current);
    }
    words
}

fn capitalized(word: &str) -> String {
    let mut chars = word.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

pub fn snake_case(name: &str) -> String {
    words(name).join("_")
}

pub fn pascal_case(name: &str) -> String {
    words(name).iter().map(|w| capitalized(w)).collect()
}

pub fn camel_case(name: &str) -> String {
    let pascal = pascal_case(name);
    let mut chars = pascal.chars();
    chars
        .next()
        .map(|first| first.to_lowercase().chain(chars).collect())
        .unwrap_or_default()
}

pub fn upper_snake_case(name: &str) -> String {
    snake_case(name).to_uppercase()
}

pub fn kebab_case(name: &str) -> String {
    words(name).join("-")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_convert_like_the_template_filters() {
        assert_eq!(snake_case("PathPlanner"), "path_planner");
        assert_eq!(pascal_case("path-planner"), "PathPlanner");
        assert_eq!(camel_case("PATH_PLANNER"), "pathPlanner");
        assert_eq!(kebab_case("HTTPServer2Go"), "http-server2-go");
        assert_eq!(upper_snake_case("Path Planner"), "PATH_PLANNER");
    }
}
