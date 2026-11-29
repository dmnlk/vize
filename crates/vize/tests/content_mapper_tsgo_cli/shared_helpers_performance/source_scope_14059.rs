//! #14059: a tsconfig may reach the helper SDK while a source it includes
//! does not; TypeScript resolves a generated import from the source.

use super::*;

const CHILD: &str = r#"<script lang="ts">
import { defineComponent } from "vue";
export default defineComponent({
  props: { title: { type: String, required: true } },
});
</script>
<template><button :title="title"><slot /></button></template>
"#;

fn view(child: &str, title: &str) -> CompactString {
    cstr!(
        r#"<script lang="ts">
import {{ defineComponent }} from "vue";
import Child from "{child}";
export default defineComponent({{
  components: {{ Child }},
  data: () => ({{ label: "row", count: 1 }}),
}});
</script>
<template><Child :title="{title}" @click="count++">{{{{ label }}}}</Child></template>
"#
    )
}

/// Install every helper subpath exactly as the published package ships it.
fn install_published_sdk(project: &Path) {
    let package = project.join("node_modules/vize");
    let published = workspace_root().join("npm/cli");
    let manifest_path = package.join("package.json");
    let mut manifest: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&manifest_path).unwrap()).unwrap();
    let shipped: serde_json::Value =
        serde_json::from_slice(&std::fs::read(published.join("package.json")).unwrap()).unwrap();
    manifest["exports"] = shipped["exports"].clone();
    std::fs::write(manifest_path, serde_json::to_vec_pretty(&manifest).unwrap()).unwrap();
    std::fs::create_dir_all(package.join("generated")).unwrap();
    for directory in ["", "generated"] {
        for entry in std::fs::read_dir(published.join(directory)).unwrap() {
            let entry = entry.unwrap();
            let name = entry.file_name();
            let name = name.to_str().unwrap();
            if [".d.ts", ".d.mts", ".d.cts"]
                .iter()
                .any(|suffix| name.ends_with(suffix))
            {
                std::fs::copy(entry.path(), package.join(directory).join(name)).unwrap();
            }
        }
    }
}

#[test]
fn standard_tsgo_checks_sources_outside_the_helper_package_scope() {
    let Some(tsgo) = std::env::var_os(TSGO_ENV).map(PathBuf::from) else {
        eprintln!("skipping shared-helper source scope: {TSGO_ENV} is not set");
        return;
    };
    // Outside the workspace: its own `node_modules/vize` must not be reachable.
    let directory = tempfile::Builder::new()
        .prefix("content-mapper-helper-scope-")
        .tempdir()
        .unwrap();
    // `tools` owns the tsconfig and the SDK; `app` installs only Vue.
    let tools = directory.path().join("tools");
    let app = directory.path().join("app");
    std::fs::create_dir_all(tools.join("src")).unwrap();
    std::fs::create_dir_all(app.join("src")).unwrap();
    std::fs::create_dir_all(app.join("node_modules")).unwrap();
    prepare_mapper_project(&tools, false);
    install_published_sdk(&tools);
    install_vue_package(&app);
    std::fs::write(app.join("src/Child.vue"), CHILD).unwrap();
    std::fs::write(app.join("src/Outside.vue"), view("./Child.vue", "label")).unwrap();
    std::fs::write(
        app.join("src/Mismatch.vue"),
        view("../../tools/src/Child.vue", "count"),
    )
    .unwrap();
    std::fs::write(tools.join("src/Child.vue"), CHILD).unwrap();
    std::fs::write(
        tools.join("src/Inside.vue"),
        view("../../app/src/Child.vue", "label"),
    )
    .unwrap();
    let write_config = |name: &str, include: &[&str]| {
        std::fs::write(
            tools.join(name),
            serde_json::to_vec_pretty(&json!({
                "compilerOptions": {
                    "strict": true,
                    "target": "ESNext",
                    "module": "ESNext",
                    "moduleResolution": "Bundler",
                    "skipLibCheck": false,
                },
                "contentMappers": [{ "package": "vize", "extensions": [".vue"] }],
                "include": include,
            }))
            .unwrap(),
        )
        .unwrap();
    };
    write_config(
        "tsconfig.json",
        &[
            "src/Inside.vue",
            "../app/src/Child.vue",
            "../app/src/Outside.vue",
        ],
    );
    write_config("tsconfig.mismatch.json", &["../app/src/Mismatch.vue"]);

    let output = run_tsgo(
        &tsgo,
        &tools,
        &[
            "--runExternalCode",
            "--noEmit",
            "--listFiles",
            "-p",
            "tsconfig.json",
            "--pretty",
            "false",
        ],
    );
    assert_success(&output);
    // The source inside the scope still shares the SDK in the same program.
    let shared_entry = loaded_sdk_files(&tools, &output)
        .into_iter()
        .filter(|file| *file == "virtual-ts.d.mts")
        .collect::<Vec<_>>();
    assert_eq!(
        shared_entry,
        ["virtual-ts.d.mts"],
        "{}",
        output_text(&output)
    );

    // A self-contained source keeps its checks against a shared component.
    let mismatch = check_project(&tsgo, &tools, "tsconfig.mismatch.json");
    let diagnostics = std::str::from_utf8(&mismatch.stdout)
        .unwrap()
        .lines()
        .filter_map(|line| line.split_once("): "))
        .map(|(location, message)| {
            (
                location.rsplit_once('(').unwrap().0.replace('\\', "/"),
                message,
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(
        diagnostics,
        [(
            "../app/src/Mismatch.vue".into(),
            "error TS2322: Type 'number' is not assignable to type 'string'."
        )],
        "{}",
        output_text(&mismatch)
    );
}
