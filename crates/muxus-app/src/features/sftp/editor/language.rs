//! Which language a file is edited as: `client/src/editor/language-detection.ts`
//! (Monaco's language ids, kept so the status bar and the header show what the
//! client shows) and the tree-sitter grammar the native editor highlights
//! each of them with.

use std::sync::OnceLock;

use regex::Regex;

/// Monaco's id for the app's general text language (logs, notes, plain configs).
pub const GENERAL_TEXT_LANGUAGE_ID: &str = "muxus-text";

const FILE_NAME_LANGUAGES: &[(&str, &str)] = &[
    (".bash_aliases", "shell"),
    (".bash_login", "shell"),
    (".bash_logout", "shell"),
    (".bash_profile", "shell"),
    (".bashrc", "shell"),
    (".editorconfig", "ini"),
    (".env", "shell"),
    (".eslintrc", "json"),
    (".gitattributes", "ini"),
    (".gitconfig", "ini"),
    (".jscsrc", "json"),
    (".jshintrc", "json"),
    (".babelrc", "json"),
    (".npmrc", "ini"),
    (".profile", "shell"),
    (".rhistory", "r"),
    (".rprofile", "r"),
    (".zlogin", "shell"),
    (".zlogout", "shell"),
    (".zprofile", "shell"),
    (".zshenv", "shell"),
    (".zshrc", "shell"),
    ("containerfile", "dockerfile"),
    ("dockerfile", "dockerfile"),
    ("gemfile", "ruby"),
    ("jakefile", "javascript"),
    ("kubeconfig", "yaml"),
    ("rakefile", "ruby"),
    ("ssh_config", "ini"),
    ("sshd_config", "ini"),
];

const EXTENSION_LANGUAGES: &[(&str, &str)] = &[
    (".abap", "abap"),
    (".aes", "aes"),
    (".ascx", "xml"),
    (".asp", "html"),
    (".aspx", "html"),
    (".azcli", "azcli"),
    (".bash", "shell"),
    (".bat", "bat"),
    (".bicep", "bicep"),
    (".bowerrc", "json"),
    (".c", "c"),
    (".cake", "csharp"),
    (".cc", "cpp"),
    (".cjs", "javascript"),
    (".clj", "clojure"),
    (".cljc", "clojure"),
    (".cljs", "clojure"),
    (".cls", "apex"),
    (".cmd", "bat"),
    (".coffee", "coffeescript"),
    (".conf", "ini"),
    (".config", "xml"),
    (".cpp", "cpp"),
    (".cpy", "python"),
    (".cs", "csharp"),
    (".cshtml", "razor"),
    (".csproj", "xml"),
    (".csp", "csp"),
    (".css", "css"),
    (".csx", "csharp"),
    (".ctp", "php"),
    (".cts", "typescript"),
    (".cxx", "cpp"),
    (".cyp", "cypher"),
    (".cypher", "cypher"),
    (".dart", "dart"),
    (".dats", "postiats"),
    (".dax", "msdax"),
    (".dockerfile", "dockerfile"),
    (".desktop", "ini"),
    (".dtd", "xml"),
    (".ecl", "ecl"),
    (".edn", "clojure"),
    (".es6", "javascript"),
    (".ex", "elixir"),
    (".exs", "elixir"),
    (".flow", "flow9"),
    (".fs", "fsharp"),
    (".fsi", "fsharp"),
    (".fsscript", "fsharp"),
    (".fsx", "fsharp"),
    (".ftl", "freemarker2"),
    (".ftlh", "freemarker2"),
    (".ftlx", "freemarker2"),
    (".gemspec", "ruby"),
    (".gitconfig", "ini"),
    (".go", "go"),
    (".gql", "graphql"),
    (".graphql", "graphql"),
    (".gyp", "python"),
    (".gypi", "python"),
    (".h", "c"),
    (".handlebars", "handlebars"),
    (".har", "json"),
    (".hats", "postiats"),
    (".hbs", "handlebars"),
    (".hcl", "hcl"),
    (".hh", "cpp"),
    (".hpp", "cpp"),
    (".htm", "html"),
    (".html", "html"),
    (".html.liquid", "liquid"),
    (".hxx", "cpp"),
    (".i3", "m3"),
    (".iecplc", "st"),
    (".iecst", "st"),
    (".ig", "m3"),
    (".ini", "ini"),
    (".jade", "pug"),
    (".jav", "java"),
    (".java", "java"),
    (".js", "javascript"),
    (".jscsrc", "json"),
    (".jshtm", "html"),
    (".jshintrc", "json"),
    (".json", "json"),
    (".jsonc", "json"),
    (".jsp", "html"),
    (".jsx", "javascript"),
    (".jl", "julia"),
    (".kt", "kotlin"),
    (".kts", "kotlin"),
    (".lc3lib", "st"),
    (".less", "less"),
    (".lex", "lexon"),
    (".ligo", "pascaligo"),
    (".liquid", "liquid"),
    (".lua", "lua"),
    (".m", "objective-c"),
    (".m3", "m3"),
    (".markdown", "markdown"),
    (".md", "markdown"),
    (".mdoc", "html"),
    (".mdown", "markdown"),
    (".mdtext", "markdown"),
    (".mdtxt", "markdown"),
    (".mdwn", "markdown"),
    (".mdx", "mdx"),
    (".mg", "m3"),
    (".mjs", "javascript"),
    (".mkd", "markdown"),
    (".mkdn", "markdown"),
    (".ml", "fsharp"),
    (".mligo", "cameligo"),
    (".mli", "fsharp"),
    (".msdax", "msdax"),
    (".mts", "typescript"),
    (".opf", "xml"),
    (".p", "pascal"),
    (".pas", "pascal"),
    (".php", "php"),
    (".php4", "php"),
    (".php5", "php"),
    (".phtml", "php"),
    (".pl", "perl"),
    (".pla", "pla"),
    (".pm", "perl"),
    (".pp", "ruby"),
    (".pq", "powerquery"),
    (".pqm", "powerquery"),
    (".properties", "ini"),
    (".props", "xml"),
    (".proto", "proto"),
    (".ps1", "powershell"),
    (".psd1", "powershell"),
    (".psm1", "powershell"),
    (".pug", "pug"),
    (".py", "python"),
    (".pyw", "python"),
    (".qs", "qsharp"),
    (".r", "r"),
    (".rb", "ruby"),
    (".rbx", "ruby"),
    (".redis", "redis"),
    (".rhistory", "r"),
    (".rjs", "ruby"),
    (".rkt", "scheme"),
    (".rlib", "rust"),
    (".rmd", "r"),
    (".rprofile", "r"),
    (".rpy", "python"),
    (".rq", "sparql"),
    (".rs", "rust"),
    (".rst", "restructuredtext"),
    (".rt", "r"),
    (".s", "mips"),
    (".sats", "postiats"),
    (".sb", "sb"),
    (".sbt", "scala"),
    (".sc", "scala"),
    (".scala", "scala"),
    (".sch", "scheme"),
    (".scm", "scheme"),
    (".scss", "scss"),
    (".sh", "shell"),
    (".shtml", "html"),
    (".sol", "sol"),
    (".sql", "sql"),
    (".ss", "scheme"),
    (".st", "st"),
    (".sv", "systemverilog"),
    (".svg", "xml"),
    (".svgz", "xml"),
    (".svh", "systemverilog"),
    (".swift", "swift"),
    (".targets", "xml"),
    (".tcl", "tcl"),
    (".tcdut", "st"),
    (".tcgvl", "st"),
    (".tcio", "st"),
    (".tcpou", "st"),
    (".tf", "hcl"),
    (".tfvars", "hcl"),
    (".timer", "ini"),
    (".toml", "ini"),
    (".ts", "typescript"),
    (".tsp", "typespec"),
    (".tsx", "typescript"),
    (".twig", "twig"),
    (".v", "verilog"),
    (".vb", "vb"),
    (".vh", "verilog"),
    (".wgsl", "wgsl"),
    (".wxi", "xml"),
    (".wxl", "xml"),
    (".wxs", "xml"),
    (".xaml", "xml"),
    (".xhtml", "html"),
    (".xml", "xml"),
    (".xsd", "xml"),
    (".xsl", "xml"),
    (".xslt", "xml"),
    (".yaml", "yaml"),
    (".yml", "yaml"),
];

/// Monaco's built-in languages and the first alias it labels each with.
const MONACO_LANGUAGES: &[(&str, &str)] = &[
    ("abap", "abap"),
    ("aes", "aes"),
    ("apex", "Apex"),
    ("azcli", "Azure CLI"),
    ("bat", "Batch"),
    ("bicep", "Bicep"),
    ("c", "C"),
    ("cameligo", "Cameligo"),
    ("clojure", "clojure"),
    ("coffeescript", "CoffeeScript"),
    ("cpp", "C++"),
    ("csharp", "C#"),
    ("csp", "CSP"),
    ("css", "CSS"),
    ("cypher", "Cypher"),
    ("dart", "Dart"),
    ("dockerfile", "Dockerfile"),
    ("ecl", "ECL"),
    ("elixir", "Elixir"),
    ("flow9", "Flow9"),
    ("freemarker2", "FreeMarker2"),
    ("fsharp", "F#"),
    ("go", "Go"),
    ("graphql", "GraphQL"),
    ("handlebars", "Handlebars"),
    ("hcl", "Terraform"),
    ("html", "HTML"),
    ("ini", "Ini"),
    ("java", "Java"),
    ("javascript", "JavaScript"),
    ("json", "JSON"),
    ("julia", "julia"),
    ("kotlin", "Kotlin"),
    ("less", "Less"),
    ("lexon", "Lexon"),
    ("liquid", "Liquid"),
    ("lua", "Lua"),
    ("m3", "Modula-3"),
    ("markdown", "Markdown"),
    ("mdx", "MDX"),
    ("mips", "MIPS"),
    ("msdax", "DAX"),
    ("muxus-text", "General Text"),
    ("mysql", "MySQL"),
    ("objective-c", "Objective-C"),
    ("pascal", "Pascal"),
    ("pascaligo", "Pascaligo"),
    ("perl", "Perl"),
    ("pgsql", "PostgreSQL"),
    ("php", "PHP"),
    ("postiats", "ATS"),
    ("powerquery", "PQ"),
    ("powershell", "PowerShell"),
    ("proto", "protobuf"),
    ("pug", "Pug"),
    ("python", "Python"),
    ("qsharp", "Q#"),
    ("r", "R"),
    ("razor", "Razor"),
    ("redis", "redis"),
    ("redshift", "Redshift"),
    ("restructuredtext", "reStructuredText"),
    ("ruby", "Ruby"),
    ("rust", "Rust"),
    ("sb", "Small Basic"),
    ("scala", "Scala"),
    ("scheme", "scheme"),
    ("scss", "Sass"),
    ("shell", "Shell"),
    ("sol", "sol"),
    ("sparql", "sparql"),
    ("sql", "SQL"),
    ("srlinux", "Nokia SR Linux"),
    ("sros", "Nokia SR OS"),
    ("st", "StructuredText"),
    ("swift", "Swift"),
    ("systemverilog", "SV"),
    ("tcl", "tcl"),
    ("twig", "Twig"),
    ("typescript", "TypeScript"),
    ("typespec", "TypeSpec"),
    ("vb", "Visual Basic"),
    ("verilog", "V"),
    ("wgsl", "WebGPU Shading Language"),
    ("xml", "XML"),
    ("yaml", "YAML"),
];

fn first_line_rules() -> &'static [(Regex, &'static str)] {
    static RULES: OnceLock<Vec<(Regex, &'static str)>> = OnceLock::new();
    RULES.get_or_init(|| {
        [
            (r"(?i)^#!.*\b(?:node|deno|bun)\b", "javascript"),
            (r"(?i)^#!.*\bpython[0-9.-]*\b", "python"),
            (r"(?i)^#!.*\b(?:ruby|jruby)\b", "ruby"),
            (r"(?i)^#!.*\bperl\b", "perl"),
            (r"(?i)^#!.*\b(?:pwsh|powershell)\b", "powershell"),
            (r"(?i)^#!.*\b(?:ba|da|k|z)?sh\b", "shell"),
            (r"(?i)^\s*(?:<\?xml\b|<svg\b|<!doctype\s+svg\b)", "xml"),
        ]
        .into_iter()
        .map(|(pattern, language)| (Regex::new(pattern).expect("a valid rule"), language))
        .collect()
    })
}

fn language_from_first_line(content: &str) -> Option<&'static str> {
    let first_line = content.split('\n').next().unwrap_or("");
    first_line_rules()
        .iter()
        .find(|(rule, _)| rule.is_match(first_line))
        .map(|(_, language)| *language)
}

fn path_rules() -> &'static [(Regex, &'static str)] {
    static RULES: OnceLock<Vec<(Regex, &'static str)>> = OnceLock::new();
    RULES.get_or_init(|| {
        [
            (r"(?:^|/)\.kube/config$", "yaml"),
            (r"(?:^|/)kubeconfig(?:-[^/]*)?$", "yaml"),
            (r"^/etc/kubernetes/[^/]+\.conf$", "yaml"),
            (r"(?:^|/)\.aws/(?:config|credentials)$", "ini"),
        ]
        .into_iter()
        .map(|(pattern, language)| (Regex::new(pattern).expect("a valid rule"), language))
        .collect()
    })
}

/// Nokia's own suffixes for config files, as the VS Code extension names them.
const SR_EXTENSION_LANGUAGES: &[(&str, &str)] = &[(".sros.cfg", "sros"), (".srl.cfg", "srlinux")];

/// The names a config file goes by when nothing says what it is: containerlab's startup
/// configs, a router's `config.cfg`.
const SR_SNIFFED_EXTENSIONS: &[&str] = &[".cfg", ".cli", ".txt", ".partial"];

/// How much of a file is read to tell what it is (UTF-16 code units, as `content.slice`).
const SR_SNIFFED_UNITS: usize = 16_384;

/// The patterns of `srLanguageFromContent`. JavaScript's `\d`, `\w` and `\b` are ASCII.
struct SrPatterns {
    /// The release header srpls reads, on the first line only: `# version=25.10.R1`.
    os_header: Regex,
    /// `# version=26.3.1`, `# platform=7220-IXR-D3L`.
    linux_header: Regex,
    /// A saved SR OS config's banner, a flat `/configure` line, MD-CLI braces or classic CLI.
    os_content: Regex,
    /// `set /` lines or SR Linux's own top-level lists in braces.
    linux_content: Regex,
}

fn sr_patterns() -> &'static SrPatterns {
    static PATTERNS: OnceLock<SrPatterns> = OnceLock::new();
    PATTERNS.get_or_init(|| {
        let rule = |pattern: &str| Regex::new(pattern).expect("a valid rule");
        SrPatterns {
            os_header: rule(
                r"(?i)^(?:#|//|!)[^\n]*(?-u:\b)version=[0-9]{2}\.[0-9]{1,2}\.R[0-9]+(?-u:\b)",
            ),
            linux_header: rule(
                r"^(?:#|//|!)[^\n]*(?-u:\b)(?:version=[0-9]{2}\.[0-9]{1,2}(?:\.[0-9]+)?(?-u:\b)|platform=[0-9A-Za-z_-]+)",
            ),
            os_content: rule(
                r"(?m)^(?:# TiMOS-|/configure [a-z]|configure(?:\s*\{)?\s*$|exit all\s*$)",
            ),
            linux_content: rule(
                r"(?m)^(?:\s*(?:set|delete) / ?[a-z]|interface (?:ethernet|mgmt|lag|irb|system|lo)[0-9A-Za-z_/.-]* \{\s*$|network-instance \S+ \{\s*$)",
            ),
        }
    })
}

/// SR OS or SR Linux, for a config file named only .cfg, .cli or .txt (or nothing):
/// containerlab's startup configs, a router's config.cfg (`srLanguageFromContent`).
pub fn sr_language_from_content(content: &str) -> Option<&'static str> {
    let mut units = 0;
    let mut end = content.len();
    for (index, c) in content.char_indices() {
        if units + c.len_utf16() > SR_SNIFFED_UNITS {
            end = index;
            break;
        }
        units += c.len_utf16();
    }
    let head = &content[..end];
    let patterns = sr_patterns();
    if patterns.os_header.is_match(head) || patterns.os_content.is_match(head) {
        return Some("sros");
    }
    if patterns.linux_header.is_match(head) || patterns.linux_content.is_match(head) {
        return Some("srlinux");
    }
    None
}

/// Whether `language` is one of the Nokia SR config languages (`isSrLanguage`).
pub fn is_sr_language(language: &str) -> bool {
    matches!(language, "sros" | "srlinux")
}

/// Extensions longest first, so compound extensions win (`.html.liquid` over `.html`).
fn extensions_by_length() -> &'static [(&'static str, &'static str)] {
    static SORTED: OnceLock<Vec<(&'static str, &'static str)>> = OnceLock::new();
    SORTED.get_or_init(|| {
        let mut sorted = EXTENSION_LANGUAGES.to_vec();
        // A stable sort keeps the table's order among equal lengths, as `Array.sort` does.
        sorted.sort_by_key(|(extension, _)| std::cmp::Reverse(extension.chars().count()));
        sorted
    })
}

/// Resolve a file to one of Monaco's built-in language ids.
pub fn language_for_path(path: &str, content: &str) -> &'static str {
    let lower_path = path.to_lowercase().replace('\\', "/");
    if let Some((_, language)) = path_rules()
        .iter()
        .find(|(rule, _)| rule.is_match(&lower_path))
    {
        return language;
    }

    // `lower_path` has `/` for `\`: a local file on Windows is named like any other.
    let lower_name = &lower_path[lower_path.rfind('/').map_or(0, |index| index + 1)..];
    if lower_name.starts_with(".env.") {
        return "shell";
    }
    if let Some((_, language)) = FILE_NAME_LANGUAGES
        .iter()
        .find(|(file, _)| *file == lower_name)
    {
        return language;
    }
    for (extension, language) in SR_EXTENSION_LANGUAGES {
        if lower_name.ends_with(extension) {
            return language;
        }
    }
    for (extension, language) in extensions_by_length() {
        if lower_name.ends_with(extension) {
            return language;
        }
    }

    if let Some(language) = language_from_first_line(content) {
        return language;
    }
    let extensionless = !lower_name
        .char_indices()
        .nth(1)
        .is_some_and(|(index, _)| lower_name[index..].contains('.'));
    if (extensionless
        || SR_SNIFFED_EXTENSIONS
            .iter()
            .any(|extension| lower_name.ends_with(extension)))
        && let Some(language) = sr_language_from_content(content)
    {
        return language;
    }
    GENERAL_TEXT_LANGUAGE_ID
}

/// How the header names a language: Monaco's id, or "General text".
pub fn header_language_label(language: &str) -> String {
    if language == GENERAL_TEXT_LANGUAGE_ID {
        "General text".into()
    } else {
        language.into()
    }
}

/// The status bar's language picker: Plain Text first, then every built-in
/// language by its first alias (`languageOptions`).
pub fn language_options() -> &'static [(&'static str, &'static str)] {
    static OPTIONS: OnceLock<Vec<(&'static str, &'static str)>> = OnceLock::new();
    OPTIONS.get_or_init(|| {
        let mut options: Vec<(&'static str, &'static str)> = MONACO_LANGUAGES.to_vec();
        options.sort_by(|left, right| muxus_core::collate::locale_compare(left.1, right.1));
        options.insert(0, ("plaintext", "Plain Text"));
        options
    })
}

/// The status bar's label for a language id.
pub fn language_label(language: &str) -> &'static str {
    language_options()
        .iter()
        .find(|(id, _)| *id == language)
        .map(|(_, label)| *label)
        .unwrap_or("Plain Text")
}

/// The tree-sitter grammar the native editor highlights a Monaco language
/// with; `text` where no grammar is bundled.
pub fn highlighter_language(language: &str, path: &str) -> &'static str {
    match language {
        "shell" => "bash",
        "javascript" => "javascript",
        "typescript" if path.to_lowercase().ends_with(".tsx") => "tsx",
        "typescript" => "typescript",
        "json" => "json",
        "yaml" => "yaml",
        "python" => "python",
        "rust" => "rust",
        "go" => "go",
        "c" => "c",
        "cpp" => "cpp",
        "csharp" => "csharp",
        "css" | "scss" | "less" => "css",
        "html" => "html",
        "java" => "java",
        "kotlin" => "kotlin",
        "lua" => "lua",
        "markdown" => "markdown",
        "php" => "php",
        "proto" => "proto",
        "ruby" => "ruby",
        "scala" => "scala",
        "sql" | "mysql" | "pgsql" | "redshift" => "sql",
        "swift" => "swift",
        "graphql" => "graphql",
        "elixir" => "elixir",
        // The SR config languages have tokenizers of their own (`features::sr_language`).
        "sros" => "sros",
        "srlinux" => "srlinux",
        GENERAL_TEXT_LANGUAGE_ID => GENERAL_TEXT_LANGUAGE_ID,
        _ => "text",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_common_and_compound_source_extensions() {
        assert_eq!(language_for_path("/srv/app/main.tsx", ""), "typescript");
        assert_eq!(language_for_path("/srv/app/site.html.liquid", ""), "liquid");
        assert_eq!(language_for_path("/infra/main.tf", ""), "hcl");
        assert_eq!(language_for_path("/src/App.csproj", ""), "xml");
        assert_eq!(language_for_path("/api/schema.graphql", ""), "graphql");
        assert_eq!(language_for_path("/srv/app/pyproject.toml", ""), "ini");
    }

    #[test]
    fn recognizes_conventional_extensionless_configuration_and_script_names() {
        assert_eq!(language_for_path("/srv/app/Dockerfile", ""), "dockerfile");
        assert_eq!(
            language_for_path("/srv/app/Containerfile", ""),
            "dockerfile"
        );
        assert_eq!(language_for_path("/home/alice/.zshrc", ""), "shell");
        assert_eq!(language_for_path("/srv/app/.env.production", ""), "shell");
        assert_eq!(language_for_path("/etc/ssh/sshd_config", ""), "ini");
        assert_eq!(language_for_path("/home/alice/.kube/config", ""), "yaml");
        assert_eq!(language_for_path("/etc/kubernetes/admin.conf", ""), "yaml");
        assert_eq!(language_for_path("/home/alice/.aws/credentials", ""), "ini");
    }

    #[test]
    fn reads_the_name_of_a_local_windows_file_after_its_last_backslash() {
        assert_eq!(
            language_for_path(r"C:\Users\alice.smith\app\Dockerfile", ""),
            "dockerfile"
        );
        assert_eq!(
            language_for_path(r"C:\Users\alice.smith\.kube\config", ""),
            "yaml"
        );
        assert_eq!(
            language_for_path(r"C:\Users\alice.smith\notes.d\readme", ""),
            GENERAL_TEXT_LANGUAGE_ID
        );
        assert_eq!(
            language_for_path(
                r"C:\Users\alice.smith\labs\pe1",
                "configure {\n    port 1/1/1 {\n    }\n}\n"
            ),
            "sros"
        );
        assert_eq!(
            language_for_path(
                r"D:\labs.v2\leaf1",
                "set / interface ethernet-1/1 admin-state enable\n"
            ),
            "srlinux"
        );
    }

    #[test]
    fn uses_a_shebang_or_xml_prologue_when_the_filename_is_ambiguous() {
        assert_eq!(
            language_for_path(
                "/usr/local/bin/deploy",
                "#!/usr/bin/env python3\nprint(\"ok\")"
            ),
            "python"
        );
        assert_eq!(
            language_for_path("/usr/local/bin/start", "#!/bin/zsh\nexec app"),
            "shell"
        );
        assert_eq!(
            language_for_path("/tmp/vector", "<?xml version=\"1.0\"?>\n<svg />"),
            "xml"
        );
    }

    #[test]
    fn falls_back_to_general_highlighting_for_text_and_unsupported_formats() {
        assert_eq!(
            language_for_path("/notes/readme.txt", ""),
            GENERAL_TEXT_LANGUAGE_ID
        );
        assert_eq!(
            language_for_path("/var/log/application.log", ""),
            GENERAL_TEXT_LANGUAGE_ID
        );
        assert_eq!(
            language_for_path("/etc/hosts", "127.0.0.1 localhost"),
            GENERAL_TEXT_LANGUAGE_ID
        );
    }

    #[test]
    fn recognizes_nokia_sr_os_and_sr_linux_configs_by_name_or_by_their_content() {
        assert_eq!(language_for_path("/labs/pe1.sros.cfg", ""), "sros");
        assert_eq!(language_for_path("/labs/leaf1.srl.cfg", ""), "srlinux");

        let saved_sros = "# TiMOS-B-25.10.R1 both/x86_64 Nokia 7750 SR\n# Configuration format version 25.10 revision 0\n\nconfigure {\n    system {\n    }\n}\n";
        assert_eq!(language_for_path("/cf3/config.cfg", saved_sros), "sros");
        assert_eq!(
            language_for_path(
                "/labs/pe1/config",
                "configure {\n    port 1/1/1 {\n    }\n}\n"
            ),
            "sros"
        );
        assert_eq!(
            language_for_path(
                "/labs/pe1.partial",
                "/configure router \"Base\" interface \"system\" admin-state enable\n"
            ),
            "sros"
        );
        assert_eq!(
            language_for_path("/labs/pe1.txt", "# version=25.10.R1\nport 1/1/1 {\n}\n"),
            "sros"
        );
        assert_eq!(
            language_for_path(
                "/labs/classic.cfg",
                "exit all\nconfigure\n    system\n        name \"pe1\"\n    exit\nexit all\n"
            ),
            "sros"
        );

        assert_eq!(
            language_for_path(
                "/labs/leaf1.cfg",
                "set / interface ethernet-1/1 admin-state enable\n"
            ),
            "srlinux"
        );
        assert_eq!(
            language_for_path(
                "/labs/leaf1.cli",
                "# version=26.3.1 platform=7220-IXR-D3L\nsystem {\n}\n"
            ),
            "srlinux"
        );
        assert_eq!(
            language_for_path(
                "/labs/leaf1.cfg",
                "interface ethernet-1/1 {\n    admin-state enable\n}\n"
            ),
            "srlinux"
        );
        assert_eq!(
            language_for_path(
                "/labs/leaf1.cfg",
                "network-instance default {\n    type default\n}\n"
            ),
            "srlinux"
        );
    }

    #[test]
    fn leaves_other_config_and_text_files_alone() {
        assert_eq!(
            sr_language_from_content("# version=2.1\n[server]\nport = 80\n"),
            None
        );
        assert_eq!(
            sr_language_from_content("[main]\n# version=26.3.1 of the tool\n"),
            None
        );
        assert_eq!(
            sr_language_from_content(
                "To install, configure the build first:\n\n    ./configure --prefix=/usr\n"
            ),
            None
        );
        assert_eq!(
            language_for_path("/etc/haproxy/haproxy.cfg", "global\n    maxconn 4096\n"),
            GENERAL_TEXT_LANGUAGE_ID
        );
        assert_eq!(
            language_for_path("/notes/howto.txt", "configure the router like this\n"),
            GENERAL_TEXT_LANGUAGE_ID
        );
        // A named format wins over the content.
        assert_eq!(
            language_for_path("/srv/app/settings.yaml", "set / interface ethernet-1/1\n"),
            "yaml"
        );
    }

    #[test]
    fn labels_languages_as_monaco_does() {
        assert_eq!(language_label("yaml"), "YAML");
        assert_eq!(language_label("shell"), "Shell");
        assert_eq!(language_label(GENERAL_TEXT_LANGUAGE_ID), "General Text");
        assert_eq!(language_options()[0], ("plaintext", "Plain Text"));
        assert_eq!(header_language_label("yaml"), "yaml");
        assert_eq!(
            header_language_label(GENERAL_TEXT_LANGUAGE_ID),
            "General text"
        );
    }

    #[test]
    fn highlights_with_the_matching_grammar() {
        assert_eq!(highlighter_language("yaml", "/a.yml"), "yaml");
        assert_eq!(highlighter_language("shell", "/deploy.sh"), "bash");
        assert_eq!(highlighter_language("typescript", "/App.tsx"), "tsx");
        assert_eq!(highlighter_language("ini", "/a.ini"), "text");
    }
}
