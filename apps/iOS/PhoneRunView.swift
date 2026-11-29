import NeutrinoKit
import SwiftUI
import UIKit

/// Tab 3: Live Graviton & CI host telemetry, pending approvals, and CI runs across repositories.
struct PhoneCIView: View {
    enum RunFilter: String, CaseIterable, Identifiable {
        case all = "All"
        case active = "Active"
        case failed = "Failed"
        case passed = "Passed"
        var id: String { rawValue }
    }

    @Environment(PhoneModel.self) private var model
    @State private var filter: RunFilter = .all

    private var filteredRuns: [Run] {
        switch filter {
        case .all:
            model.inbox.runs
        case .active:
            model.inbox.runs.filter { !$0.state.finished }
        case .failed:
            model.inbox.runs.filter { $0.state == .failure || $0.state == .cancelled }
        case .passed:
            model.inbox.runs.filter { $0.state == .success }
        }
    }

    var body: some View {
        NavigationStack {
            List {
                if let ci = model.ciInfo {
                    Section("Runner & Host") {
                        VStack(alignment: .leading, spacing: 10) {
                            HStack(spacing: 8) {
                                PhoneStatusDot(color: ci.graviton ? N.mint : N.rose, size: 7, pulse: ci.graviton)
                                Text(ci.graviton ? "Graviton Ready" : "Graviton Unreachable")
                                    .font(.subheadline.weight(.semibold))
                                    .foregroundStyle(ci.graviton ? N.text : N.danger)
                                Spacer()
                                if let nexus = ci.nexus, !nexus.isEmpty {
                                    PhoneBadge(text: "Nexus: \(nexus)", color: N.violet, monospaced: true)
                                }
                            }
                            if let err = ci.gravitonError {
                                Text(err).font(.caption).foregroundStyle(N.danger)
                            }
                            HStack(spacing: 8) {
                                PhoneMetricTile(
                                    label: "CPUs",
                                    value: "\(ci.usedCpus)/\(ci.budgetCpus)",
                                    color: ci.usedCpus > 0 ? N.amber : N.text,
                                    subtitle: "\(ci.running) running"
                                )
                                PhoneMetricTile(
                                    label: "Memory",
                                    value: String(format: "%.1f/%.0f GB", Double(ci.usedMemoryMib) / 1024.0, Double(ci.budgetMemoryMib) / 1024.0),
                                    color: N.sky,
                                    subtitle: "\(ci.queued) queued"
                                )
                            }
                        }
                        .padding(.vertical, 4)
                    }
                }

                if !model.inbox.waiting.isEmpty {
                    Section("Waiting for Approval") {
                        ForEach(model.inbox.waiting) { w in
                            ApprovalRow(waiting: w)
                        }
                    }
                }

                Section {
                    Picker("Filter", selection: $filter) {
                        ForEach(RunFilter.allCases) { f in
                            Text(f.rawValue).tag(f)
                        }
                    }
                    .pickerStyle(.segmented)

                    if filteredRuns.isEmpty {
                        ContentUnavailableView(
                            "No CI runs",
                            systemImage: "bolt.circle",
                            description: Text("Runs across your hosted repositories appear here.")
                        )
                    } else {
                        ForEach(filteredRuns) { r in
                            NavigationLink(value: RunRef(repo: r.repo, id: r.id)) {
                                PhoneRunRow(run: r)
                            }
                        }
                    }
                } header: {
                    Text("Recent Runs")
                }
            }
            .navigationTitle("CI")
            .refreshable { await model.refresh() }
            .navigationDestination(for: RunRef.self) { PhoneRunView(ref: $0) }
            .navigationDestination(for: PullRef.self) { PhonePullView(ref: $0) }
            .navigationDestination(for: CommitRef.self) { PhoneCommitView(repo: $0.repo, sha: $0.sha) }
        }
    }
}

/// A run: its jobs and steps, a job's log, artifacts, cancelling, rerunning, approving.
struct PhoneRunView: View {
    @Environment(PhoneModel.self) private var model
    var ref: RunRef
    @State private var detail: RunDetail?
    @State private var artifacts: [Artifact] = []
    @State private var downloadingPath: String?
    @State private var shareFileURL: URL?
    @State private var error: String?

    var body: some View {
        List {
            if let d = detail {
                let r = d.run
                Section {
                    HStack(spacing: 10) {
                        PhoneStateIcon(state: r.state).font(.title2)
                        VStack(alignment: .leading, spacing: 2) {
                            Text("\(r.name) run \(r.number)").font(.headline)
                            Text("\(r.eventLabel) · \(r.repo) · \(r.pull.map { "#\($0)" } ?? r.branch ?? "") · \(r.shortSHA)")
                                .font(.caption)
                                .foregroundStyle(.secondary)
                            if let secs = r.duration() {
                                Text("Duration \(formatDuration(secs))")
                                    .font(.caption2.monospaced())
                                    .foregroundStyle(.tertiary)
                            }
                        }
                    }
                    if let e = r.error { Text(e).font(.footnote).foregroundStyle(N.danger) }
                    ForEach(d.warnings, id: \.self) { warning in
                        Label(warning, systemImage: "exclamationmark.triangle")
                            .font(.caption)
                            .foregroundStyle(N.warn)
                    }
                    if !r.state.finished {
                        Button(role: .destructive) {
                            Task { if let d = await model.cancel(repo: ref.repo, run: r) { detail = d } }
                        } label: {
                            Label("Cancel run", systemImage: "faceid")
                        }
                        .disabled(model.busy != nil)
                    } else {
                        Button {
                            Task { if let d = await model.rerun(repo: ref.repo, run: r) { detail = d } }
                        } label: {
                            Label("Rerun Workflow", systemImage: "arrow.clockwise")
                        }
                        .disabled(model.busy != nil)
                    }
                }

                ForEach(d.jobs) { j in
                    Section {
                        if j.state == .waiting {
                            VStack(alignment: .leading, spacing: 8) {
                                Label("Waiting to deploy to \(j.environment ?? "?")", systemImage: "hand.raised.fill").foregroundStyle(N.warn)
                                ApprovalButtons { yes in if let d = await model.approve(repo: ref.repo, job: j, yes) { detail = d } }
                                    .disabled(model.busy != nil)
                            }
                        }
                        if let by = j.approvedBy { Text("Approved by \(by)").font(.caption).foregroundStyle(.secondary) }
                        if let e = j.error { Text(e).font(.footnote).foregroundStyle(N.danger) }
                        ForEach(j.steps) { s in
                            HStack(spacing: 8) {
                                PhoneStateIcon(state: s.state).font(.caption)
                                Text(s.name).font(.subheadline).foregroundStyle(s.state == .skipped ? .secondary : .primary).lineLimit(1)
                                Spacer()
                                if let start = s.startedAt {
                                    let dur = (s.finishedAt ?? Int64(Date().timeIntervalSince1970)) - start
                                    if dur > 0 {
                                        Text(formatDuration(dur))
                                            .font(.caption2.monospaced())
                                            .foregroundStyle(.tertiary)
                                    }
                                }
                                if let code = s.exitCode, code != 0 {
                                    Text("exit \(code)").font(.caption.monospaced()).foregroundStyle(N.danger)
                                }
                            }
                        }
                        NavigationLink("Log") { PhoneLogView(repo: ref.repo, job: j) }
                        if j.frozenSnapshotPath != nil {
                            Button {
                                UIPasteboard.general.string = "ntr run attach \(r.number) -j \(j.key)"
                            } label: {
                                HStack {
                                    Label("Frozen VM Snapshot", systemImage: "snowflake")
                                        .foregroundStyle(N.accent)
                                    Spacer()
                                    if let bytes = j.frozenSizeBytes {
                                        Text(bytes.formatted(.byteCount(style: .file)))
                                            .font(.caption.monospaced())
                                            .foregroundStyle(.secondary)
                                    }
                                    Text("Copy CLI")
                                        .font(.caption.weight(.medium))
                                        .foregroundStyle(.secondary)
                                }
                            }
                        }
                    } header: {
                        HStack {
                            PhoneStateIcon(state: j.state)
                            Text(j.name)
                        }
                    }
                }

                if !artifacts.isEmpty {
                    Section("Artifacts (\(artifacts.count))") {
                        ForEach(artifacts) { art in
                            Button {
                                Task { await downloadAndShare(art) }
                            } label: {
                                HStack {
                                    Label((art.path as NSString).lastPathComponent, systemImage: "doc.zipper")
                                        .lineLimit(1)
                                    Spacer()
                                    if downloadingPath == art.path {
                                        ProgressView()
                                    } else {
                                        Text(Int64(art.size).formatted(.byteCount(style: .file)))
                                            .font(.caption.monospaced())
                                            .foregroundStyle(.secondary)
                                    }
                                }
                            }
                            .disabled(downloadingPath != nil)
                        }
                    }
                }
            } else if let error {
                ContentUnavailableView("Can't load it", systemImage: "exclamationmark.triangle", description: Text(error))
            } else {
                ProgressView()
            }
        }
        .navigationTitle("Run")
        .navigationBarTitleDisplayMode(.inline)
        .refreshable { await load() }
        .task {
            await load()
            // Keep it current while it runs.
            while !Task.isCancelled, detail?.run.state.finished == false {
                try? await Task.sleep(for: .seconds(3))
                await load()
            }
        }
        .sheet(item: Binding(
            get: { shareFileURL.map { ShareURLBox(url: $0) } },
            set: { if $0 == nil { shareFileURL = nil } }
        )) { box in
            ActivityShareSheet(url: box.url)
        }
    }

    private func load() async {
        guard let service = model.service else { return }
        do {
            async let dTask = service.run(repo: ref.repo, id: ref.id)
            async let aTask = service.artifacts(repo: ref.repo, run: ref.id)
            detail = try await dTask
            artifacts = (try? await aTask) ?? []
            error = nil
        } catch {
            self.error = error.localizedDescription
        }
    }

    private func downloadAndShare(_ artifact: Artifact) async {
        guard let service = model.service else { return }
        downloadingPath = artifact.path
        defer { downloadingPath = nil }
        do {
            let data = try await service.download(repo: ref.repo, run: ref.id, path: artifact.path)
            let name = (artifact.path as NSString).lastPathComponent
            let dest = FileManager.default.temporaryDirectory.appendingPathComponent(name.isEmpty ? "artifact.bin" : name)
            try data.write(to: dest, options: .atomic)
            shareFileURL = dest
        } catch {
            model.notice = error.localizedDescription
        }
    }
}

private struct ShareURLBox: Identifiable {
    var url: URL
    var id: String { url.path }
}

private struct ActivityShareSheet: UIViewControllerRepresentable {
    var url: URL

    func makeUIViewController(context _: Context) -> UIActivityViewController {
        UIActivityViewController(activityItems: [url], applicationActivities: nil)
    }

    func updateUIViewController(_: UIActivityViewController, context _: Context) {}
}

/// A job's log, followed while the job runs.
struct PhoneLogView: View {
    @Environment(PhoneModel.self) private var model
    var repo: String
    var job: RunJob
    @State private var text = ""
    @State private var next: UInt64 = 0
    @State private var autoScroll = true
    @State private var copied = false

    var body: some View {
        ScrollViewReader { proxy in
            ScrollView {
                Text(text.isEmpty ? "No output yet." : text)
                    .font(.system(size: 11, design: .monospaced))
                    .textSelection(.enabled)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(10)
                Color.clear.frame(height: 1).id("end")
            }
            .onChange(of: next) {
                if autoScroll { proxy.scrollTo("end") }
            }
        }
        .background(N.well)
        .navigationTitle(job.name)
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            ToolbarItemGroup(placement: .topBarTrailing) {
                Button {
                    autoScroll.toggle()
                } label: {
                    Image(systemName: autoScroll ? "arrow.down.to.line.circle.fill" : "arrow.down.to.line.circle")
                }
                .accessibilityLabel("Follow log")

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
                .disabled(text.isEmpty)
                .accessibilityLabel("Copy log")
            }
        }
        .task {
            guard let service = model.service else { return }
            while !Task.isCancelled {
                guard let chunk = try? await service.jobLog(repo: repo, job: job.id, offset: next) else { return }
                text += chunk.text.replacingOccurrences(of: "\u{1B}\\[[0-9;?]*[A-Za-z]", with: "", options: .regularExpression)
                let grew = chunk.next > next
                next = chunk.next
                if chunk.done { return }
                if !grew { try? await Task.sleep(for: .seconds(1)) }
            }
        }
    }
}
