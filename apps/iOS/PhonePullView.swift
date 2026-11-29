import NeutrinoKit
import SwiftUI

/// A pull request: changes, review tour, version interdiff, verification receipt, stack sync, and merge.
struct PhonePullView: View {
    enum FileMode: String, CaseIterable, Identifiable {
        case all = "All Files"
        case tour = "Review Tour"
        var id: String { rawValue }
    }

    @Environment(PhoneModel.self) private var model
    var ref: PullRef
    @State private var detail: PullDetail?
    @State private var error: String?
    @State private var strategy: MergeStrategy = .merge
    @State private var deleteSource = true

    @State private var fileMode: FileMode = .all
    @State private var compareFromVersion: UInt32 = 0
    @State private var compareToVersion: UInt32 = 0
    @State private var interdiff: VersionInterdiff?
    @State private var syncReport: StackSyncReport?

    var body: some View {
        List {
            if let d = detail {
                let p = d.pull
                Section {
                    VStack(alignment: .leading, spacing: 6) {
                        HStack {
                            PhoneStateChip(state: p.state)
                            Spacer()
                            Text("\(p.versions) version\(p.versions == 1 ? "" : "s")")
                                .font(.caption)
                                .foregroundStyle(.secondary)
                        }
                        Text(p.title).font(.title3.weight(.semibold))
                        Text("\(p.source) → \(p.target)").font(.caption.monospaced()).foregroundStyle(N.accent)
                        Text("Opened \(Format.ago(p.createdAt)) · updated \(Format.ago(p.updatedAt))").font(.caption).foregroundStyle(.secondary)
                        if !p.body.isEmpty { Text(p.body).font(.subheadline).padding(.top, 4) }
                    }
                }

                if p.state == .open {
                    Section("Merge") {
                        if let m = d.mergeability {
                            Label(m.clean ? (m.fastForward ? "Can fast-forward" : "Merges cleanly") : "Conflicts in \(m.conflicts.joined(separator: ", "))",
                                  systemImage: m.clean ? "checkmark.circle.fill" : "exclamationmark.triangle.fill")
                                .foregroundStyle(m.clean ? N.ok : N.danger)
                        }
                        let missing = missingChecks(d.rule?.requiredChecks ?? [], in: d.checks)
                        if !missing.isEmpty {
                            Label("Needs \(missing.joined(separator: ", "))", systemImage: "lock.shield").foregroundStyle(N.warn)
                        }
                        Picker("Strategy", selection: $strategy) {
                            ForEach(MergeStrategy.allCases) { Text($0.label).tag($0) }
                        }
                        Toggle("Delete \(p.source) afterwards", isOn: $deleteSource)
                        Button {
                            Task {
                                if await model.merge(p, strategy: strategy, deleteSource: deleteSource) { await load() }
                            }
                        } label: {
                            Label(model.busy == "Merging" ? "Merging…" : "Merge", systemImage: "faceid")
                        }
                        .disabled(d.mergeability?.clean != true || !missing.isEmpty || model.busy != nil)
                    }
                } else if let sha = p.mergeSha {
                    Section { Label("Merged as \(sha.prefix(7))", systemImage: "checkmark.seal.fill").foregroundStyle(N.accent) }
                }

                if let receipt = d.receipt {
                    receiptSection(receipt)
                }

                if !d.stack.isEmpty {
                    stackSection(d.stack, pull: p)
                }

                if !d.checks.isEmpty {
                    Section("Checks") {
                        ForEach(d.checks) { r in
                            NavigationLink(value: RunRef(repo: r.repo, id: r.id)) { PhoneRunRow(run: r) }
                        }
                    }
                }

                filesSection(d)

                if !d.commits.isEmpty {
                    Section("Commits (\(d.commits.count))") {
                        ForEach(d.commits) { c in
                            NavigationLink(value: CommitRef(repo: ref.repo, sha: c.sha)) {
                                VStack(alignment: .leading, spacing: 2) {
                                    Text(c.subject).font(.subheadline).lineLimit(2)
                                    Text("\(c.shortSHA) · \(c.author.name)").font(.caption.monospaced()).foregroundStyle(.secondary)
                                }
                            }
                        }
                    }
                }

                if p.state != .merged {
                    Section {
                        Button(role: p.state == .open ? .destructive : nil) {
                            Task {
                                let target: PullState = p.state == .open ? .closed : .open
                                if let updated = await model.updatePull(repo: ref.repo, number: p.number, state: target) {
                                    detail = updated
                                }
                            }
                        } label: {
                            Label(p.state == .open ? "Close Pull Request" : "Reopen Pull Request",
                                  systemImage: p.state == .open ? "xmark.circle" : "arrow.uturn.backward.circle")
                        }
                        .disabled(model.busy != nil)
                    }
                }
            } else if let error {
                ContentUnavailableView("Can't load it", systemImage: "exclamationmark.triangle", description: Text(error))
            } else {
                ProgressView()
            }
        }
        .navigationTitle("#\(ref.number)")
        .navigationBarTitleDisplayMode(.inline)
        .refreshable { await load() }
        .task { await load() }
    }

    @ViewBuilder
    private func receiptSection(_ r: VerificationReceipt) -> some View {
        let riskColor: Color = switch r.riskLevel.lowercased() {
        case "high", "critical": N.danger
        case "medium": N.warn
        default: N.mint
        }
        Section("Verification Receipt") {
            HStack {
                Text("Risk Level").font(.subheadline)
                Spacer()
                PhoneBadge(text: r.riskLevel.uppercased(), color: riskColor, monospaced: true)
            }
            if r.provenanceCount > 0 || r.deviceSignedCount > 0 {
                LabeledContent("Provenance", value: "\(r.provenanceCount) verified · \(r.deviceSignedCount) Face ID")
                    .font(.caption)
            }
            if !r.verifiedChecks.isEmpty {
                LabeledContent("Checks", value: r.verifiedChecks.joined(separator: ", "))
                    .font(.caption)
            }
            if !r.publicSymbolDeltas.isEmpty {
                Text("API changes: \(r.publicSymbolDeltas.count) symbol\(r.publicSymbolDeltas.count == 1 ? "" : "s")")
                    .font(.caption)
                    .foregroundStyle(N.sky)
            }
            if !r.dependencyFiles.isEmpty {
                Text("Dependencies: \(r.dependencyFiles.joined(separator: ", "))")
                    .font(.caption)
                    .foregroundStyle(N.amber)
            }
            if !r.securityPaths.isEmpty {
                Text("Security paths: \(r.securityPaths.joined(separator: ", "))")
                    .font(.caption)
                    .foregroundStyle(N.danger)
            }
        }
    }

    @ViewBuilder
    private func stackSection(_ stack: [StackMember], pull: PullRequest) -> some View {
        Section("Stack (\(stack.count))") {
            ForEach(stack) { member in
                NavigationLink(value: PullRef(repo: ref.repo, number: member.number)) {
                    HStack(spacing: 8) {
                        Text("#\(member.number)")
                            .font(N.mono(12, weight: .semibold))
                            .foregroundStyle(member.number == pull.number ? N.accent : N.sky)
                        VStack(alignment: .leading, spacing: 2) {
                            Text(member.title)
                                .font(.subheadline.weight(member.number == pull.number ? .semibold : .regular))
                                .lineLimit(1)
                            Text("\(member.source) → \(member.target)")
                                .font(N.mono(10.5))
                                .foregroundStyle(.secondary)
                                .lineLimit(1)
                        }
                        Spacer()
                        PhoneStateChip(state: member.state)
                    }
                }
            }
            Button {
                Task {
                    if let report = await model.syncStack(repo: ref.repo, pull: pull.number) {
                        syncReport = report
                        await load()
                    }
                }
            } label: {
                Label("Sync Stack", systemImage: "arrow.triangle.2.circlepath")
            }
            .disabled(model.busy != nil)

            if let syncReport {
                ForEach(syncReport.updated) { out in
                    HStack {
                        Text("#\(out.number) \(out.source)").font(N.mono(11))
                        Spacer()
                        Text(out.conflict ?? (out.newSha.map { String($0.prefix(7)) } ?? "synced"))
                            .font(N.mono(11))
                            .foregroundStyle(out.conflict == nil ? N.ok : N.danger)
                    }
                }
            }
        }
    }

    @ViewBuilder
    private func filesSection(_ d: PullDetail) -> some View {
        let p = d.pull
        let baseRev = p.state == .open ? p.target : (d.latest?.baseSha ?? p.target)
        let headRev = d.latest?.headSha ?? p.headSha
        let displayedFiles = interdiff?.files ?? d.files

        Section("Files (\(displayedFiles.count))") {
            if !d.tour.isEmpty {
                Picker("Order", selection: $fileMode) {
                    ForEach(FileMode.allCases) { m in
                        Text(m.rawValue).tag(m)
                    }
                }
                .pickerStyle(.segmented)
            }

            if d.versions.count > 1 {
                HStack(spacing: 8) {
                    Text("Compare").font(.caption).foregroundStyle(.secondary)
                    Picker("From", selection: $compareFromVersion) {
                        Text("Base").tag(UInt32(0))
                        ForEach(d.versions) { v in
                            Text("v\(v.version)").tag(v.version)
                        }
                    }
                    .labelsHidden()
                    Text("→").font(.caption).foregroundStyle(.secondary)
                    Picker("To", selection: $compareToVersion) {
                        ForEach(d.versions) { v in
                            Text("v\(v.version)").tag(v.version)
                        }
                    }
                    .labelsHidden()
                }
                .onChange(of: compareFromVersion) { _, _ in Task { await loadInterdiff(d) } }
                .onChange(of: compareToVersion) { _, _ in Task { await loadInterdiff(d) } }
            }

            if fileMode == .tour, !d.tour.isEmpty, interdiff == nil {
                ForEach(d.tour, id: \.path) { step in
                    let change = d.files.first(where: { $0.path == step.path })
                    NavigationLink {
                        PhoneDiffView(
                            repo: ref.repo,
                            pullNumber: p.number,
                            base: baseRev,
                            head: headRev,
                            fromVersion: nil,
                            toVersion: nil,
                            path: step.path,
                            notes: d.notes.filter { $0.path == step.path },
                            onNotesChanged: { detail = $0 }
                        )
                    } label: {
                        VStack(alignment: .leading, spacing: 3) {
                            HStack(spacing: 6) {
                                PhoneBadge(text: step.tier, color: N.indigo, monospaced: true)
                                Text(step.path).font(.caption.monospaced()).lineLimit(1).truncationMode(.head)
                                Spacer()
                                if let change {
                                    Text("+\(change.additions) −\(change.deletions)").font(.caption2.monospaced()).foregroundStyle(.secondary)
                                }
                            }
                            Text(step.reason)
                                .font(.caption2)
                                .foregroundStyle(.secondary)
                                .lineLimit(2)
                        }
                    }
                }
            } else {
                ForEach(displayedFiles) { f in
                    NavigationLink {
                        let usingInterdiff = interdiff != nil && compareFromVersion > 0 && compareFromVersion != compareToVersion
                        PhoneDiffView(
                            repo: ref.repo,
                            pullNumber: p.number,
                            base: baseRev,
                            head: headRev,
                            fromVersion: usingInterdiff ? compareFromVersion : nil,
                            toVersion: usingInterdiff ? compareToVersion : nil,
                            path: f.path,
                            notes: (interdiff?.notes ?? d.notes).filter { $0.path == f.path },
                            onNotesChanged: { detail = $0 }
                        )
                    } label: {
                        HStack {
                            Text(f.status.letter).font(.caption.monospaced().weight(.semibold)).foregroundStyle(N.status(f.status))
                            Text(f.path).font(.caption.monospaced()).lineLimit(1).truncationMode(.head)
                            Spacer()
                            if (interdiff?.notes ?? d.notes).contains(where: { $0.path == f.path && !$0.resolved }) {
                                Image(systemName: "text.bubble").font(.caption2).foregroundStyle(N.warn)
                            }
                            Text("+\(f.additions) −\(f.deletions)").font(.caption2.monospaced()).foregroundStyle(.secondary)
                        }
                    }
                }
            }
        }
    }

    private func load() async {
        guard let service = model.service else { return }
        do {
            let d = try await service.pull(repo: ref.repo, number: ref.number)
            detail = d
            if compareToVersion == 0, let last = d.versions.last {
                compareToVersion = last.version
            }
            error = nil
        } catch {
            self.error = error.localizedDescription
        }
    }

    private func loadInterdiff(_ d: PullDetail) async {
        guard compareFromVersion > 0, compareToVersion > 0, compareFromVersion != compareToVersion,
              let service = model.service else {
            interdiff = nil
            return
        }
        interdiff = try? await service.compareVersions(
            repo: ref.repo,
            number: d.pull.number,
            fromVersion: compareFromVersion,
            toVersion: compareToVersion
        )
    }
}

/// One file's diff, unified, with interactive inline review notes and resolve toggles.
struct PhoneDiffView: View {
    private struct DraftNoteTarget: Identifiable {
        var side: Side
        var line: UInt32
        var preview: String
        var id: String { "\(side.rawValue):\(line)" }
    }

    @Environment(PhoneModel.self) private var model
    var repo: String
    var pullNumber: UInt32
    var base: String
    var head: String
    var fromVersion: UInt32?
    var toVersion: UInt32?
    var path: String
    @State var notes: [Note]
    var onNotesChanged: ((PullDetail) -> Void)?

    @State private var diff: FileDiff?
    @State private var error: String?
    @State private var draftTarget: DraftNoteTarget?

    var body: some View {
        ScrollView([.vertical, .horizontal]) {
            LazyVStack(alignment: .leading, spacing: 0) {
                if let d = diff {
                    if d.binary || d.tooLarge {
                        Text(d.binary ? "Binary file" : "Too large to show").foregroundStyle(.secondary).padding()
                    }
                    ForEach(Array(d.hunks.enumerated()), id: \.offset) { _, h in
                        Text(h.header).font(.caption.monospaced()).foregroundStyle(.secondary).padding(.horizontal, 8).padding(.vertical, 4)
                        ForEach(Array(h.lines.enumerated()), id: \.offset) { _, l in
                            Button {
                                if let target = noteTarget(for: l) {
                                    draftTarget = target
                                }
                            } label: {
                                line(l)
                            }
                            .buttonStyle(.plain)

                            ForEach(notesAt(l)) { n in
                                noteBubble(n)
                            }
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
        .task(id: "\(fromVersion ?? 0):\(toVersion ?? 0):\(path)") {
            guard let service = model.service else { return }
            do {
                if let fromVersion, let toVersion {
                    diff = try await service.compareVersionDiff(
                        repo: repo,
                        number: pullNumber,
                        fromVersion: fromVersion,
                        toVersion: toVersion,
                        path: path
                    )
                } else {
                    diff = try await service.compareDiff(repo: repo, base: base, head: head, path: path)
                }
            } catch {
                self.error = error.localizedDescription
            }
        }
        .sheet(item: $draftTarget) { target in
            AddDiffNoteSheet(
                repo: repo,
                pullNumber: pullNumber,
                path: path,
                side: target.side,
                line: target.line,
                preview: target.preview
            ) { updated in
                notes = updated.notes.filter { $0.path == path }
                onNotesChanged?(updated)
            }
        }
    }

    private func noteBubble(_ n: Note) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            Text(n.text)
                .font(.caption)
                .foregroundStyle(n.resolved ? N.muted : N.text)
            HStack(spacing: 10) {
                Text(Format.ago(n.createdAt))
                    .font(.caption2)
                    .foregroundStyle(.tertiary)
                Button(n.resolved ? "Reopen" : "Resolve") {
                    Task {
                        if let updated = await model.resolveNote(repo: repo, number: pullNumber, note: n.id, resolved: !n.resolved) {
                            notes = updated.notes.filter { $0.path == path }
                            onNotesChanged?(updated)
                        }
                    }
                }
                .font(.caption2.weight(.semibold))
                .foregroundStyle(n.resolved ? N.amber : N.mint)
                .buttonStyle(.borderless)
            }
        }
        .padding(8)
        .background(N.raised, in: RoundedRectangle(cornerRadius: 8))
        .padding(.leading, 40)
        .padding(.vertical, 3)
    }

    private func noteTarget(for l: DiffLine) -> DraftNoteTarget? {
        if l.kind == .removed, let old = l.oldLine {
            return DraftNoteTarget(side: .old, line: old, preview: l.text)
        }
        if let new = l.newLine {
            return DraftNoteTarget(side: .new, line: new, preview: l.text)
        }
        if let old = l.oldLine {
            return DraftNoteTarget(side: .old, line: old, preview: l.text)
        }
        return nil
    }

    private func notesAt(_ l: DiffLine) -> [Note] {
        let side: Side = l.kind == .removed ? .old : .new
        let n = l.kind == .removed ? l.oldLine : l.newLine
        return notes.filter { $0.side == side && $0.currentLine == n }
    }

    private func line(_ l: DiffLine) -> some View {
        let (sign, bg, emph): (String, Color, Color) = switch l.kind {
        case .added: ("+", N.ok.opacity(0.12), N.ok.opacity(0.24))
        case .removed: ("−", N.danger.opacity(0.12), N.danger.opacity(0.24))
        case .context: (" ", .clear, .clear)
        }
        return HStack(spacing: 6) {
            Text((l.kind == .removed ? l.oldLine : l.newLine).map(String.init) ?? "").frame(width: 32, alignment: .trailing).foregroundStyle(.tertiary)
            Text(sign).foregroundStyle(l.kind == .added ? N.ok : N.danger)
            Text(SyntaxHighlight.attributedLine(text: l.text, syntax: l.syntax, segments: l.segments, fallback: N.body, emph: emph))
        }
        .font(.system(size: 11, design: .monospaced))
        .padding(.horizontal, 6)
        .frame(minHeight: 18, alignment: .leading)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(bg)
    }
}

private struct AddDiffNoteSheet: View {
    @Environment(PhoneModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    var repo: String
    var pullNumber: UInt32
    var path: String
    var side: Side
    var line: UInt32
    var preview: String
    var onSaved: (PullDetail) -> Void

    @State private var text = ""

    var body: some View {
        NavigationStack {
            Form {
                Section("\(path):\(line)") {
                    Text(preview.trimmingCharacters(in: .whitespaces))
                        .font(N.mono(11.5))
                        .foregroundStyle(.secondary)
                        .lineLimit(3)
                }
                Section("Review Note") {
                    TextField("Comment on this line…", text: $text, axis: .vertical)
                        .lineLimit(3...8)
                }
                Section {
                    Button(model.busy == "Adding note" ? "Posting…" : "Post Note") {
                        Task {
                            let clean = text.trimmingCharacters(in: .whitespacesAndNewlines)
                            if let updated = await model.addNote(repo: repo, number: pullNumber, path: path, side: side, line: line, text: clean) {
                                onSaved(updated)
                                dismiss()
                            }
                        }
                    }
                    .disabled(text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || model.busy != nil)
                }
            }
            .navigationTitle("Add Review Note")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
            }
        }
    }
}
