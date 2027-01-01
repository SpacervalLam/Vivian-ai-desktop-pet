import { readFile } from 'node:fs/promises';
import { build } from 'esbuild';
import ts from 'typescript';

// Resolve the two local dispatch forms used by the desktop: a conditional
// and a const object of command names indexed by the selected action.
// Keep unresolved branches visible even when other branches are literals.
function choices(arg, ancestors = new Set()) {
  if (!arg || ancestors.has(arg)) return [undefined];
  const seen = new Set(ancestors).add(arg);
  if (ts.isStringLiteralLike(arg)) return [arg];
  if (ts.isConditionalExpression(arg)) return [...choices(arg.whenTrue, seen), ...choices(arg.whenFalse, seen)];
  if (!ts.isElementAccessExpression(arg) || !ts.isIdentifier(arg.expression)) return [undefined];
  for (let scope = arg.parent; scope; scope = scope.parent) {
    if (!ts.isBlock(scope) && !ts.isSourceFile(scope)) continue;
    for (const stmt of scope.statements) {
      if (!ts.isVariableStatement(stmt) || !(stmt.declarationList.flags & ts.NodeFlags.Const)) continue;
      const table = stmt.declarationList.declarations.find(d => d.name.text === arg.expression.text)?.initializer;
      if (table && ts.isObjectLiteralExpression(table)) {
        return table.properties.flatMap(p => ts.isPropertyAssignment(p) ? choices(p.initializer, seen) : [undefined]);
      }
    }
  }
  return [undefined];
}

// Follow the actual entry points (including lazy windows). A file left on disk
// may no longer ship with the application.
export async function desktopSources() {
  const { metafile } = await build({
    entryPoints: ['src/main.tsx'], bundle: true, write: false, metafile: true,
    format: 'esm', packages: 'external', loader: { '.css': 'empty' },
  });
  return Object.keys(metafile.inputs).filter(file => /\.(?:tsx?|jsx?)$/.test(file));
}

export async function desktopCommands() {
  const files = await desktopSources();
  const calls = [];
  const dynamic = [];
  for (const file of files) {
    const source = await readFile(file, 'utf8');
    if (!source.includes('invoke') && !source.includes('<SchemaSettings')) continue;
    const tree = ts.createSourceFile(file, source, ts.ScriptTarget.Latest, true);
    const names = new Set(['invoke']);
    for (const stmt of tree.statements) {
      if (!ts.isImportDeclaration(stmt) || stmt.moduleSpecifier.text !== '@tauri-apps/api/core') continue;
      const bindings = stmt.importClause?.namedBindings;
      if (bindings && ts.isNamedImports(bindings)) {
        for (const spec of bindings.elements) {
          if (spec.propertyName?.text === 'invoke') names.add(spec.name.text);
        }
      }
    }
    function check(arg, node) {
      const values = choices(arg);
      const line = tree.getLineAndCharacterOfPosition(node.getStart(tree)).line + 1;
      if (!values.length || values.includes(undefined)) {
        dynamic.push({ file, line, expression: arg?.getText(tree) });
      }
      for (const { text: command } of values.filter(Boolean)) {
        if (!command.startsWith('plugin:')) calls.push({ command, file, line });
      }
    }
    function visit(node) {
      if (ts.isCallExpression(node) && ts.isIdentifier(node.expression) && names.has(node.expression.text)) {
        check(node.arguments[0], node);
      }
      // SchemaSettings forwards its command prop to invoke.
      if ((ts.isJsxSelfClosingElement(node) || ts.isJsxOpeningElement(node)) && node.tagName.text === 'SchemaSettings') {
        const prop = node.attributes.properties.find(p => ts.isJsxAttribute(p) && p.name.text === 'command');
        const arg = prop?.initializer;
        check(arg && ts.isJsxExpression(arg) ? arg.expression : arg, node);
      }
      ts.forEachChild(node, visit);
    }
    visit(tree);
  }

  const lib = await readFile('src-tauri/src/lib.rs', 'utf8');
  const block = lib.match(/tauri::generate_handler!\s*\[([\s\S]*?)\]\s*\)/)?.[1];
  if (!block) throw new Error('Missing Tauri command registration');
  const commands = new Map();
  for (const raw of block.replace(/\/\/[^\n]*/g, '').split(',')) {
    const handler = raw.trim();
    if (!handler) continue;
    const name = handler.split('::').at(-1);
    if (commands.has(name)) throw new Error(`Duplicate Tauri command ${name}`);
    commands.set(name, handler);
  }
  return { files, commands, calls, dynamic };
}
