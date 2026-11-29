import NeutrinoKit
import SwiftUI
import UIKit

func sortedEntries(_ entries: [TreeEntry]) -> [TreeEntry] {
    entries.sorted { a, b in
        if a.kind.isFolder != b.kind.isFolder { return a.kind.isFolder }
        return a.name.localizedStandardCompare(b.name) == .orderedAscending
    }
}

struct TreeEntryRow: View {
    var repo: String
    var rev: String?
    var entry: TreeEntry
    var lastCommit: EntryCommit?

    private var iconName: String {
        switch entry.kind {
        case .dir: "folder.fill"
        case .submodule: "shippingbox"
        case .symlink: "link"
        case .executable: "terminal"
        case .file: "doc.text"
        }
    }

    private var iconColor: Color {
        entry.kind.isFolder ? N.sky : (entry.kind == .executable ? N.mint : N.muted)
    }

    var body: some View {
        Group {
            if entry.kind.isFolder {
                NavigationLink(value: DirRef(repo: repo, rev: rev, path: entry.path)) {
                    rowContent
                }
            } else {
                NavigationLink(value: FileRef(repo: repo, rev: rev, path: entry.path)) {
                    rowContent
                }
            }
        }
    }

    private var rowContent: some View {
        VStack(alignment: .leading, spacing: 3) {
            HStack(spacing: 9) {
                Image(systemName: iconName)
                    .font(.subheadline)
                    .foregroundStyle(iconColor)
                    .frame(width: 18)
                Text(entry.name)
                    .font(N.mono(13.5, weight: entry.kind.isFolder ? .semibold : .regular))
                    .foregroundStyle(N.text)
                    .lineLimit(1)
                Spacer()
                if let size = entry.size {
                    Text(Int64(size).formatted(.byteCount(style: .file)))
                        .font(N.mono(11))
                        .foregroundStyle(N.faint)
                }
            }
            if let lastCommit {
                HStack(spacing: 6) {
                    Text(lastCommit.subject)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                    Spacer()
                    Text(Format.ago(lastCommit.time))
                        .font(.caption2)
                        .foregroundStyle(.tertiary)
                }
                .padding(.leading, 27)
            }
        }
        .padding(.vertical, 2)
    }
}

/// Nested directory listing inside a repository.
struct PhoneDirectoryView: View {
    @Environment(PhoneModel.self) private var model
    var repo: String
    var rev: String?
    var path: String

    @State private var tree: TreeListing?
    @State private var commits: [String: EntryCommit] = [:]
    @State private var error: String?

    private var title: String {
        path.isEmpty ? repo : (path as NSString).lastPathComponent
    }

    var body: some View {
        List {
            if let error {
                Label(error, systemImage: "exclamationmark.triangle")
                    .font(.footnote)
                    .foregroundStyle(N.danger)
            } else if let tree {
                let sorted = sortedEntries(tree.entries)
                Section(path.isEmpty ? (rev ?? "HEAD") : path) {
                    ForEach(sorted) { entry in
                        TreeEntryRow(repo: repo, rev: rev, entry: entry, lastCommit: commits[entry.name])
                    }
                }
            } else {
                ProgressView()
            }
        }
        .navigationTitle(title)
        .navigationBarTitleDisplayMode(.inline)
        .refreshable { await load() }
        .task { await load() }
    }

    private func load() async {
        guard let service = model.service else { return }
        do {
            async let treeTask = service.tree(repo: repo, rev: rev, path: path)
            async let commitsTask = service.treeCommits(repo: repo, rev: rev, path: path)
            let t = try await treeTask
            let c = (try? await commitsTask) ?? []
            tree = t
            commits = Dictionary(uniqueKeysWithValues: c.map { ($0.name, $0) })
            error = nil
        } catch {
            self.error = error.localizedDescription
        }
    }
}

/// File content viewer with Tree-sitter syntax highlighting and Markdown toggle.
struct PhoneBlobView: View {
    @Environment(PhoneModel.self) private var model
    var repo: String
    var rev: String?
    var path: String

    @State private var blob: BlobContent?
    @State private var error: String?
    @State private var showRaw = false
    @State private var copied = false

    private var fileName: String {
        (path as NSString).lastPathComponent
    }

    private var isMarkdown: Bool {
        let lower = fileName.lowercased()
        return lower.hasSuffix(".md") || lower.hasSuffix(".markdown")
    }

    var body: some View {
        Group {
            if let error {
                ContentUnavailableView("Can't load file", systemImage: "exclamationmark.triangle", description: Text(error))
            } else if let blob {
                if blob.binary || blob.tooLarge {
                    ContentUnavailableView(
                        blob.binary ? "Binary file" : "File too large",
                        systemImage: "doc",
                        description: Text(Int64(blob.size).formatted(.byteCount(style: .file)))
                    )
                } else if let text = blob.text {
                    if isMarkdown && !showRaw {
                        ScrollView {
                            PhoneMarkdownView(text: text)
                                .padding(16)
                        }
                        .background(N.ground)
                    } else {
                        codeScrollView(text: text, syntax: blob.syntax)
                    }
                } else {
                    Text("Empty file").foregroundStyle(.secondary)
                }
            } else {
                ProgressView()
            }
        }
        .navigationTitle(fileName)
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            ToolbarItemGroup(placement: .topBarTrailing) {
                if isMarkdown {
                    Button(showRaw ? "Rendered" : "Raw") {
                        showRaw.toggle()
                    }
                    .font(.caption.weight(.medium))
                }
                if let text = blob?.text {
                    Button {
                        UIPasteboard.general.string = text
                        copied = true
                        Task {
                            try? await Task.sleep(for: .seconds(1.5))
                            copied = false
                        }
                    } label: {
                        Image(systemName: copied ? "checkmark" : "doc.on.doc")
                    }
                    .accessibilityLabel("Copy file")
                }
            }
        }
        .task {
            guard let service = model.service else { return }
            do {
                blob = try await service.blob(repo: repo, rev: rev, path: path)
            } catch {
                self.error = error.localizedDescription
            }
        }
    }

    private func codeScrollView(text: String, syntax: [[SyntaxSpan]]) -> some View {
        let lines = text.split(separator: "\n", omittingEmptySubsequences: false).map(String.init)
        return ScrollView([.vertical, .horizontal]) {
            LazyVStack(alignment: .leading, spacing: 0) {
                ForEach(Array(lines.enumerated()), id: \.offset) { idx, raw in
                    let spans = idx < syntax.count ? syntax[idx] : []
                    HStack(alignment: .firstTextBaseline, spacing: 10) {
                        Text("\(idx + 1)")
                            .font(N.mono(11))
                            .foregroundStyle(N.faint)
                            .frame(minWidth: 34, alignment: .trailing)
                        Text(SyntaxHighlight.attributedLine(text: raw, syntax: spans, fallback: N.body, expandTabs: true))
                            .font(N.mono(12))
                            .textSelection(.enabled)
                    }
                    .padding(.horizontal, 10)
                    .padding(.vertical, 1.5)
                }
            }
            .padding(.vertical, 8)
        }
        .background(N.well)
    }
}

/// Commit detail: message, parents, provenance verification, and changed files.
struct PhoneCommitView: View {
    @Environment(PhoneModel.self) private var model
    var repo: String
    var sha: String

    @State private var detail: CommitDetail?
    @State private var verification: ProvenanceVerification?
    @State private var error: String?

    var body: some View {
        List {
            if let d = detail {
                Section {
                    VStack(alignment: .leading, spacing: 8) {
                        Text(d.subject)
                            .font(.headline)
                            .foregroundStyle(N.text)
                        if !d.body.isEmpty {
                            Text(d.body)
                                .font(.subheadline)
                                .foregroundStyle(N.body)
                        }
                        HStack(spacing: 8) {
                            Text(String(d.sha.prefix(12)))
                                .font(N.mono(12, weight: .semibold))
                                .foregroundStyle(N.sky)
                            Button {
                                UIPasteboard.general.string = d.sha
                            } label: {
                                Image(systemName: "doc.on.doc")
                                    .font(.caption)
                                    .foregroundStyle(.secondary)
                            }
                            .buttonStyle(.borderless)
                        }
                        Text("\(d.author.name) · \(Format.full(d.author.time))")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                        if !d.refs.isEmpty {
                            ScrollView(.horizontal, showsIndicators: false) {
                                HStack(spacing: 5) {
                                    ForEach(d.refs, id: \.name) { r in
                                        PhoneBadge(text: r.name, color: r.kind == .head ? N.indigo : N.sky, monospaced: true)
                                    }
                                }
                            }
                        }
                    }
                    .padding(.vertical, 4)
                }

                if let v = verification, !v.records.isEmpty {
                    Section("Provenance") {
                        HStack(spacing: 8) {
                            Image(systemName: v.valid ? "checkmark.seal.fill" : "exclamationmark.triangle.fill")
                                .foregroundStyle(v.valid ? N.mint : N.danger)
                            VStack(alignment: .leading, spacing: 2) {
                                Text(v.valid ? "Ed25519 signature verified" : "Verification issue")
                                    .font(.subheadline.weight(.medium))
                                Text("\(v.verifiedCount) verified · \(v.deviceSignedCount) Face ID signed")
                                    .font(.caption)
                                    .foregroundStyle(.secondary)
                            }
                        }
                        ForEach(v.issues, id: \.self) { issue in
                            Text(issue).font(.caption).foregroundStyle(N.danger)
                        }
                    }
                }

                if !d.parents.isEmpty {
                    Section("Parents") {
                        ForEach(d.parents, id: \.self) { p in
                            NavigationLink(value: CommitRef(repo: repo, sha: p)) {
                                Text(String(p.prefix(10)))
                                    .font(N.mono(13))
                                    .foregroundStyle(N.indigo)
                            }
                        }
                    }
                }

                Section("Files (\(d.files.count))") {
                    ForEach(d.files) { f in
                        NavigationLink {
                            PhoneCommitDiffView(repo: repo, sha: d.sha, path: f.path)
                        } label: {
                            HStack(spacing: 8) {
                                Text(f.status.letter)
                                    .font(N.mono(12, weight: .bold))
                                    .foregroundStyle(N.status(f.status))
                                Text(f.path)
                                    .font(N.mono(12.5))
                                    .lineLimit(1)
                                    .truncationMode(.head)
                                Spacer()
                                Text("+\(f.additions) −\(f.deletions)")
                                    .font(N.mono(11))
                                    .foregroundStyle(.secondary)
                            }
                        }
                    }
                }
            } else if let error {
                ContentUnavailableView("Can't load commit", systemImage: "exclamationmark.triangle", description: Text(error))
            } else {
                ProgressView()
            }
        }
        .navigationTitle(String(sha.prefix(7)))
        .navigationBarTitleDisplayMode(.inline)
        .task {
            guard let service = model.service else { return }
            do {
                async let commitTask = service.commit(repo: repo, sha: sha)
                async let verifyTask: ProvenanceVerification? = try? service.verifyProvenance(repo: repo, rev: sha)
                detail = try await commitTask
                verification = await verifyTask
            } catch {
                self.error = error.localizedDescription
            }
        }
    }
}

struct PhoneCommitDiffView: View {
    @Environment(PhoneModel.self) private var model
    var repo: String
    var sha: String
    var path: String

    @State private var diff: FileDiff?
    @State private var error: String?

    var body: some View {
        ScrollView([.vertical, .horizontal]) {
            LazyVStack(alignment: .leading, spacing: 0) {
                if let d = diff {
                    if d.binary || d.tooLarge {
                        Text(d.binary ? "Binary file" : "Too large to show").foregroundStyle(.secondary).padding()
                    }
                    ForEach(Array(d.hunks.enumerated()), id: \.offset) { _, h in
                        Text(h.header)
                            .font(N.mono(11))
                            .foregroundStyle(.secondary)
                            .padding(.horizontal, 8)
                            .padding(.vertical, 4)
                        ForEach(Array(h.lines.enumerated()), id: \.offset) { _, l in
                            let (sign, bg, emph): (String, Color, Color) = switch l.kind {
                            case .added: ("+", N.ok.opacity(0.12), N.ok.opacity(0.24))
                            case .removed: ("−", N.danger.opacity(0.12), N.danger.opacity(0.24))
                            case .context: (" ", .clear, .clear)
                            }
                            HStack(spacing: 6) {
                                Text((l.kind == .removed ? l.oldLine : l.newLine).map(String.init) ?? "")
                                    .frame(width: 32, alignment: .trailing)
                                    .foregroundStyle(.tertiary)
                                Text(sign)
                                    .foregroundStyle(l.kind == .added ? N.ok : N.danger)
                                Text(SyntaxHighlight.attributedLine(text: l.text, syntax: l.syntax, segments: l.segments, fallback: N.body, emph: emph))
                            }
                            .font(N.mono(11.5))
                            .padding(.horizontal, 6)
                            .frame(minHeight: 18, alignment: .leading)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .background(bg)
                        }
                    }
                } else if let error {
                    Text(error).foregroundStyle(N.danger).padding()
                } else {
                    ProgressView().padding()
                }
            }
        }
        .background(N.well)
        .navigationTitle((path as NSString).lastPathComponent)
        .navigationBarTitleDisplayMode(.inline)
        .task {
            guard let service = model.service else { return }
            do {
                diff = try await service.fileDiff(repo: repo, sha: sha, path: path, context: 3)
            } catch {
                self.error = error.localizedDescription
            }
        }
    }
}

/// Branches and tags for a hosted repository.
struct PhoneBranchesView: View {
    @Environment(PhoneModel.self) private var model
    var repo: String

    @State private var branches: [Branch] = []
    @State private var error: String?

    private var locals: [Branch] { branches.filter { $0.kind == .local } }
    private var tags: [Branch] { branches.filter { $0.kind == .tag } }

    var body: some View {
        List {
            if let error {
                Label(error, systemImage: "exclamationmark.triangle")
                    .font(.footnote)
                    .foregroundStyle(N.danger)
            }
            if !locals.isEmpty {
                Section("Branches (\(locals.count))") {
                    ForEach(locals) { b in
                        NavigationLink(value: DirRef(repo: repo, rev: b.isHead ? nil : b.name, path: "")) {
                            VStack(alignment: .leading, spacing: 4) {
                                HStack(spacing: 6) {
                                    Text(b.name)
                                        .font(N.mono(13.5, weight: .semibold))
                                        .foregroundStyle(N.text)
                                    if b.isHead {
                                        PhoneBadge(text: "default", color: N.indigo)
                                    }
                                    if b.merged == true {
                                        PhoneBadge(text: "merged", color: N.violet)
                                    }
                                    Spacer()
                                    if let a = b.ahead, let behind = b.behind, (a > 0 || behind > 0) {
                                        Text("↑\(a) ↓\(behind)")
                                            .font(N.mono(11))
                                            .foregroundStyle(N.sky)
                                    }
                                }
                                HStack {
                                    Text(b.subject)
                                        .font(.caption)
                                        .foregroundStyle(.secondary)
                                        .lineLimit(1)
                                    Spacer()
                                    Text(Format.ago(b.time))
                                        .font(.caption2)
                                        .foregroundStyle(.tertiary)
                                }
                            }
                            .padding(.vertical, 2)
                        }
                    }
                }
            }
            if !tags.isEmpty {
                Section("Tags (\(tags.count))") {
                    ForEach(tags) { t in
                        NavigationLink(value: DirRef(repo: repo, rev: t.name, path: "")) {
                            HStack {
                                Label(t.name, systemImage: "tag.fill")
                                    .font(N.mono(13))
                                    .foregroundStyle(N.amber)
                                Spacer()
                                Text(Format.ago(t.time))
                                    .font(.caption2)
                                    .foregroundStyle(.tertiary)
                            }
                        }
                    }
                }
            }
        }
        .navigationTitle("Branches & Tags")
        .navigationBarTitleDisplayMode(.inline)
        .refreshable { await load() }
        .task { await load() }
    }

    private func load() async {
        guard let service = model.service else { return }
        do {
            branches = try await service.branches(repo: repo)
            error = nil
        } catch {
            self.error = error.localizedDescription
        }
    }
}

/// Branch protection rules and overrides for a hosted repository.
struct PhoneBranchRulesView: View {
    @Environment(PhoneModel.self) private var model
    var repo: String

    @State private var rules: [BranchRule] = []
    @State private var overrides: [RuleOverride] = []
    @State private var error: String?
    @State private var adding = false

    var body: some View {
        List {
            if let error {
                Label(error, systemImage: "exclamationmark.triangle")
                    .font(.footnote)
                    .foregroundStyle(N.danger)
            }

            Section("Protection Rules") {
                if rules.isEmpty {
                    Text("No branch rules yet.")
                        .font(.subheadline)
                        .foregroundStyle(.secondary)
                } else {
                    ForEach(rules) { rule in
                        VStack(alignment: .leading, spacing: 4) {
                            Text(rule.pattern)
                                .font(N.mono(14, weight: .semibold))
                                .foregroundStyle(N.text)
                            Text(rule.summary)
                                .font(.caption)
                                .foregroundStyle(.secondary)
                            if !rule.requiredChecks.isEmpty {
                                Text("Required checks: \(rule.requiredChecks.joined(separator: ", "))")
                                    .font(.caption2)
                                    .foregroundStyle(N.amber)
                            }
                        }
                        .padding(.vertical, 2)
                        .swipeActions(edge: .trailing) {
                            Button(role: .destructive) {
                                Task { await delete(rule.pattern) }
                            } label: {
                                Label("Delete", systemImage: "trash")
                            }
                        }
                    }
                }
            }

            if !overrides.isEmpty {
                Section("Recent Overrides") {
                    ForEach(Array(overrides.enumerated()), id: \.offset) { _, ov in
                        VStack(alignment: .leading, spacing: 2) {
                            HStack {
                                Text(ov.refName).font(N.mono(12, weight: .semibold))
                                Spacer()
                                Text(Format.ago(ov.at)).font(.caption2).foregroundStyle(.tertiary)
                            }
                            Text("\(ov.rule) — \(ov.reason)")
                                .font(.caption)
                                .foregroundStyle(.secondary)
                        }
                    }
                }
            }
        }
        .navigationTitle("Branch Rules")
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            ToolbarItem(placement: .topBarTrailing) {
                Button {
                    adding = true
                } label: {
                    Image(systemName: "plus")
                }
            }
        }
        .refreshable { await load() }
        .task { await load() }
        .sheet(isPresented: $adding, onDismiss: { Task { await load() } }) {
            AddBranchRuleSheet(repo: repo) { updated in
                rules = updated
            }
        }
    }

    private func load() async {
        guard let service = model.service else { return }
        do {
            async let rTask = service.rules(repo: repo)
            async let oTask = service.overrides(repo: repo)
            rules = try await rTask
            overrides = (try? await oTask) ?? []
            error = nil
        } catch {
            self.error = error.localizedDescription
        }
    }

    private func delete(_ pattern: String) async {
        guard let service = model.service else { return }
        do {
            rules = try await service.deleteRule(repo: repo, pattern: pattern)
        } catch {
            self.error = error.localizedDescription
        }
    }
}

private struct AddBranchRuleSheet: View {
    @Environment(PhoneModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    var repo: String
    var onSave: ([BranchRule]) -> Void

    @State private var pattern = "main"
    @State private var requirePull = true
    @State private var blockForce = true
    @State private var blockDelete = true
    @State private var checksText = ""
    @State private var saving = false
    @State private var error: String?

    var body: some View {
        NavigationStack {
            Form {
                Section("Branch Pattern") {
                    TextField("main or release/*", text: $pattern)
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                }
                Section("Guards") {
                    Toggle("Require pull requests", isOn: $requirePull)
                    Toggle("Block force-push", isOn: $blockForce)
                    Toggle("Block branch delete", isOn: $blockDelete)
                }
                Section("Required Checks") {
                    TextField("Comma-separated (optional)", text: $checksText)
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                }
                if let error {
                    Section { Text(error).font(.footnote).foregroundStyle(N.danger) }
                }
                Section {
                    Button(saving ? "Saving…" : "Save Rule") {
                        Task { await save() }
                    }
                    .disabled(pattern.trimmingCharacters(in: .whitespaces).isEmpty || saving)
                }
            }
            .navigationTitle("Add Rule")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
            }
        }
    }

    private func save() async {
        guard let service = model.service else { return }
        saving = true
        defer { saving = false }
        let checks = checksText
            .split(separator: ",")
            .map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }
            .filter { !$0.isEmpty }
        let rule = BranchRule(
            pattern: pattern.trimmingCharacters(in: .whitespacesAndNewlines),
            requirePull: requirePull,
            blockForce: blockForce,
            blockDelete: blockDelete,
            requiredChecks: checks
        )
        do {
            let updated = try await service.setRule(repo: repo, rule: rule)
            onSave(updated)
            dismiss()
        } catch {
            self.error = error.localizedDescription
        }
    }
}
