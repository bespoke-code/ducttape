//! Checks that the app holds no code for tests: test code lives in test
//! modules, and shipped code uses every public function. The compiler does
//! not report unused public functions, because another crate could use them.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;
use syn::visit::{self, Visit};
use syn::{
    Attribute, ExprMethodCall, File, ItemMod, Macro, PathSegment, Signature, UseRename, Visibility,
};

/// Crates that hold only tests and their doubles.
const TEST_CRATES: [&str; 2] = ["stitch-testkit", "stitch-contract-tests"];

/// What the shipped source defines and uses. Test modules are left out.
#[derive(Default)]
struct Shipped {
    /// Names in calls, paths and macros. Fields and definitions do not
    /// count, but a variable with the name of a function hides that function.
    used: HashSet<String>,
    public_functions: Vec<String>,
    /// Test conditions on anything but a module.
    test_items: usize,
    /// The folder of the submodules of the current file.
    folder: PathBuf,
}

impl Shipped {
    fn read(&mut self, file: &Path) {
        let source = std::fs::read_to_string(file).unwrap();
        self.visit_file(&syn::parse_file(&source).unwrap());
    }

    fn function(&mut self, visibility: &Visibility, signature: &Signature) {
        if matches!(visibility, Visibility::Public(_)) {
            self.public_functions.push(signature.ident.to_string());
        }
    }

    fn unused(&self) -> Vec<&str> {
        let mut unused: Vec<&str> = self
            .public_functions
            .iter()
            .map(String::as_str)
            .filter(|name| !self.used.contains(*name))
            .collect();
        unused.sort_unstable();
        unused
    }
}

fn words(tokens: &impl ToString) -> Vec<String> {
    let text = tokens.to_string();
    text.split(|c: char| !c.is_alphanumeric() && c != '_')
        .map(str::to_owned)
        .collect()
}

fn is_test_condition(attribute: &Attribute) -> bool {
    let condition = attribute.meta.require_list();
    attribute.path().is_ident("cfg")
        && condition.is_ok_and(|list| words(&list.tokens).iter().any(|word| word == "test"))
}

impl<'ast> Visit<'ast> for Shipped {
    fn visit_item_mod(&mut self, module: &'ast ItemMod) {
        if module.attrs.iter().any(is_test_condition) {
            return;
        }
        let name = module.ident.to_string();
        let folder = self.folder.join(&name);
        let parent = std::mem::replace(&mut self.folder, folder);
        if module.content.is_none() {
            let file = parent.join(format!("{name}.rs"));
            let nested = self.folder.join("mod.rs");
            self.read(if file.is_file() { &file } else { &nested });
        }
        visit::visit_item_mod(self, module);
        self.folder = parent;
    }

    fn visit_attribute(&mut self, attribute: &'ast Attribute) {
        self.test_items += usize::from(is_test_condition(attribute));
    }

    fn visit_expr_method_call(&mut self, call: &'ast ExprMethodCall) {
        self.used.insert(call.method.to_string());
        visit::visit_expr_method_call(self, call);
    }

    fn visit_path_segment(&mut self, segment: &'ast PathSegment) {
        self.used.insert(segment.ident.to_string());
        visit::visit_path_segment(self, segment);
    }

    fn visit_use_rename(&mut self, import: &'ast UseRename) {
        self.used.insert(import.ident.to_string());
    }

    fn visit_macro(&mut self, call: &'ast Macro) {
        self.used.extend(words(&call.tokens));
    }

    fn visit_item_fn(&mut self, function: &'ast syn::ItemFn) {
        self.function(&function.vis, &function.sig);
        visit::visit_item_fn(self, function);
    }

    fn visit_impl_item_fn(&mut self, function: &'ast syn::ImplItemFn) {
        self.function(&function.vis, &function.sig);
        visit::visit_impl_item_fn(self, function);
    }
}

/// The libraries and programs of the app.
fn shipped() -> Shipped {
    let output = Command::new(env!("CARGO"))
        .args(["metadata", "--no-deps", "--format-version=1", "--offline"])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .unwrap();
    let workspace: Value = serde_json::from_slice(&output.stdout).unwrap();
    let mut shipped = Shipped::default();
    for package in workspace["packages"].as_array().unwrap() {
        if TEST_CRATES.contains(&package["name"].as_str().unwrap()) {
            continue;
        }
        for target in package["targets"].as_array().unwrap() {
            if target["kind"][0] == "lib" || target["kind"][0] == "bin" {
                let root = Path::new(target["src_path"].as_str().unwrap());
                shipped.folder = root.parent().unwrap().to_owned();
                shipped.read(root);
            }
        }
    }
    shipped
}

#[test]
fn test_code_stays_in_test_modules() {
    assert_eq!(shipped().test_items, 0);
}

#[test]
fn the_app_uses_every_public_function() {
    let shipped = shipped();
    assert!(shipped.public_functions.len() > 100, "the source is read");
    assert_eq!(shipped.unused(), [""; 0]);
}

#[test]
fn code_for_tests_is_found() {
    let source: File = syn::parse_quote! {
        impl Photo {
            pub fn shown() {}
            pub fn printed() {}
            pub fn only_tested(&self) -> u8 { self.only_tested }
            #[cfg(test)]
            fn helper() {}
        }
        fn main() {
            Photo::shown();
            println!("{}", Photo::printed());
        }
        #[cfg(test)]
        mod tests {
            fn a_test() { Photo::only_tested(); }
        }
    };
    let mut shipped = Shipped::default();
    shipped.visit_file(&source);
    assert_eq!(shipped.unused(), ["only_tested"]);
    assert_eq!(shipped.test_items, 1);
}
