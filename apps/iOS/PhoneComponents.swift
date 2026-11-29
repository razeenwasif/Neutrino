import NeutrinoKit
import SwiftUI

/// Root 4-tab shell shown once the phone is paired with a Neutrino server.
struct PhoneTabShell: View {
    @Environment(PhoneModel.self) private var model

    private var ciBadge: Int {
        let activeOrFailed = model.inbox.runs.filter { !$0.state.finished || $0.state == .failure }.count
        return activeOrFailed
    }

    var body: some View {
        @Bindable var model = model
        TabView(selection: $model.selectedTab) {
            Tab("Inbox", systemImage: "tray.fill", value: PhoneTab.inbox) {
                InboxView()
            }
            .badge(model.inbox.waiting.count)

            Tab("Repos", systemImage: "folder.fill", value: PhoneTab.repos) {
                PhoneReposView()
            }

            Tab("CI", systemImage: "bolt.circle.fill", value: PhoneTab.ci) {
                PhoneCIView()
            }
            .badge(ciBadge)

            Tab("Server", systemImage: "server.rack", value: PhoneTab.server) {
                PhoneServerView()
            }
        }
        .background(N.ground)
        .alert("Something went wrong", isPresented: Binding(get: { model.notice != nil }, set: { if !$0 { model.notice = nil } })) {
            Button("OK", role: .cancel) {}
        } message: {
            Text(model.notice ?? "")
        }
        .overlay(alignment: .bottom) {
            if let busy = model.busy {
                Label(busy + "…", systemImage: "hourglass")
                    .font(.footnote.weight(.medium))
                    .foregroundStyle(N.text)
                    .padding(.horizontal, 14)
                    .padding(.vertical, 8)
                    .background(.ultraThinMaterial, in: Capsule())
                    .padding(.bottom, 64)
            }
        }
    }
}

// MARK: - Shared Stratus T3 components

struct PhoneStatusDot: View {
    var color: Color
    var size: CGFloat = 6
    var pulse = false

    var body: some View {
        Circle()
            .fill(color)
            .frame(width: size, height: size)
            .shadow(color: pulse ? color.opacity(0.65) : .clear, radius: 3)
    }
}

struct PhoneBadge: View {
    var text: String
    var color: Color = N.muted
    var background: Color? = nil
    var monospaced = false

    var body: some View {
        Text(text)
            .font(monospaced ? N.mono(10.5, weight: .semibold) : .system(size: 10.5, weight: .semibold))
            .foregroundStyle(color)
            .padding(.horizontal, 7)
            .padding(.vertical, 3)
            .background(background ?? color.opacity(0.14), in: Capsule())
            .lineLimit(1)
    }
}

struct PhoneStateChip: View {
    var state: PullState

    var body: some View {
        let color: Color = switch state {
        case .open: N.mint
        case .merged: N.violet
        case .closed: N.rose
        }
        PhoneBadge(text: state.label, color: color)
    }
}

struct PhoneBranchFlow: View {
    var source: String
    var target: String

    var body: some View {
        HStack(spacing: 4) {
            Text(source).foregroundStyle(N.indigo).lineLimit(1).truncationMode(.middle)
            Image(systemName: "arrow.right").font(.system(size: 9, weight: .bold)).foregroundStyle(N.faint)
            Text(target).foregroundStyle(N.sky).lineLimit(1).truncationMode(.middle)
        }
        .font(N.mono(11, weight: .medium))
    }
}

struct PhoneMetricTile: View {
    var label: String
    var value: String
    var color: Color = N.text
    var subtitle: String? = nil

    var body: some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(label.uppercased())
                .font(.system(size: 9.5, weight: .semibold))
                .tracking(0.5)
                .foregroundStyle(N.faint)
                .lineLimit(1)
            Text(value)
                .font(N.mono(18, weight: .bold))
                .foregroundStyle(color)
                .lineLimit(1)
            if let subtitle {
                Text(subtitle)
                    .font(.system(size: 10))
                    .foregroundStyle(N.muted)
                    .lineLimit(1)
            }
        }
        .padding(.horizontal, 10)
        .padding(.vertical, 8)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(N.surfaceSubtle, in: RoundedRectangle(cornerRadius: 10, style: .continuous))
    }
}

struct PhoneLanguageBar: View {
    var languages: [LanguageShare]

    private var totalBytes: Double {
        Double(max(1, languages.reduce(0) { $0 + $1.bytes }))
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            GeometryReader { geo in
                HStack(spacing: 2) {
                    ForEach(Array(languages.prefix(6).enumerated()), id: \.offset) { idx, lang in
                        let fraction = Double(lang.bytes) / totalBytes
                        RoundedRectangle(cornerRadius: 3, style: .continuous)
                            .fill(N.lane(UInt16(idx)))
                            .frame(width: max(4, (geo.size.width - CGFloat(max(0, min(languages.count, 6) - 1)) * 2) * fraction))
                    }
                }
            }
            .frame(height: 7)

            FlowTagsView(items: Array(languages.prefix(6).enumerated()).map { idx, lang in
                let pct = Int(((Double(lang.bytes) / totalBytes) * 100).rounded())
                return (lang.name, "\(pct)%", N.lane(UInt16(idx)))
            })
        }
    }
}

private struct FlowTagsView: View {
    var items: [(name: String, detail: String, color: Color)]

    var body: some View {
        LazyVGrid(columns: [GridItem(.adaptive(minimum: 100), alignment: .leading)], alignment: .leading, spacing: 6) {
            ForEach(Array(items.enumerated()), id: \.offset) { _, item in
                HStack(spacing: 5) {
                    Circle().fill(item.color).frame(width: 7, height: 7)
                    Text(item.name).font(.caption.weight(.medium)).foregroundStyle(N.body).lineLimit(1)
                    Text(item.detail).font(N.mono(10.5)).foregroundStyle(N.muted)
                }
            }
        }
    }
}

func formatDuration(_ seconds: Int64?) -> String {
    guard let s = seconds, s >= 0 else { return "" }
    if s < 60 { return "\(s)s" }
    if s < 3600 { return "\(s / 60)m \(s % 60)s" }
    return "\(s / 3600)h \(s % 3600 / 60)m"
}

// MARK: - Markdown renderer for iOS

struct PhoneMarkdownView: View {
    var text: String

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            ForEach(Array(PhoneMarkdown.blocks(text).enumerated()), id: \.offset) { _, block in
                view(block)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .textSelection(.enabled)
    }

    @ViewBuilder
    private func view(_ block: PhoneMarkdown.Block) -> some View {
        switch block {
        case let .heading(level, text):
            VStack(alignment: .leading, spacing: 5) {
                Text(PhoneMarkdown.inline(text))
                    .font(.system(size: [0, 21, 18, 15, 14, 13, 13][min(level, 6)], weight: .semibold))
                    .foregroundStyle(N.text)
                    .padding(.top, level <= 2 ? 6 : 2)
                if level <= 2 {
                    Rectangle().fill(N.hairline).frame(height: 1)
                }
            }
        case let .paragraph(text):
            Text(PhoneMarkdown.inline(text))
                .font(.subheadline)
                .foregroundStyle(N.body)
                .lineSpacing(3)
        case let .list(items, ordered):
            VStack(alignment: .leading, spacing: 5) {
                ForEach(Array(items.enumerated()), id: \.offset) { i, item in
                    HStack(alignment: .firstTextBaseline, spacing: 7) {
                        Text(item.task.map { $0 ? "☑︎" : "☐" } ?? (ordered ? "\(i + 1)." : "•"))
                            .font(.caption)
                            .foregroundStyle(item.task == true ? N.mint : N.faint)
                            .frame(minWidth: 14, alignment: .trailing)
                        Text(PhoneMarkdown.inline(item.text))
                            .font(.subheadline)
                            .foregroundStyle(N.body)
                            .lineSpacing(3)
                    }
                    .padding(.leading, CGFloat(item.depth) * 14)
                }
            }
        case let .quote(text):
            HStack(spacing: 10) {
                RoundedRectangle(cornerRadius: 2).fill(N.indigo.opacity(0.65)).frame(width: 2.5)
                Text(PhoneMarkdown.inline(text))
                    .font(.subheadline)
                    .foregroundStyle(N.muted)
                    .lineSpacing(3)
            }
            .padding(.vertical, 2)
            .fixedSize(horizontal: false, vertical: true)
        case let .code(text, language):
            VStack(alignment: .leading, spacing: 0) {
                if !language.isEmpty {
                    Text(language)
                        .font(N.mono(10, weight: .semibold))
                        .foregroundStyle(N.faint)
                        .padding(.horizontal, 10)
                        .padding(.top, 8)
                }
                ScrollView(.horizontal, showsIndicators: false) {
                    Text(text)
                        .font(N.mono(11.5))
                        .foregroundStyle(N.body)
                        .padding(.horizontal, 10)
                        .padding(.vertical, language.isEmpty ? 10 : 7)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(N.surfaceSubtle, in: RoundedRectangle(cornerRadius: 9, style: .continuous))
        case let .table(header, rows):
            ScrollView(.horizontal, showsIndicators: false) {
                Grid(alignment: .leading, horizontalSpacing: 14, verticalSpacing: 6) {
                    GridRow {
                        ForEach(Array(header.enumerated()), id: \.offset) { _, cell in
                            Text(PhoneMarkdown.inline(cell))
                                .font(.caption.weight(.semibold))
                                .foregroundStyle(N.text)
                        }
                    }
                    Rectangle().fill(N.hairline).frame(height: 1).gridCellUnsizedAxes(.horizontal)
                    ForEach(Array(rows.enumerated()), id: \.offset) { _, row in
                        GridRow {
                            ForEach(Array(row.enumerated()), id: \.offset) { _, cell in
                                Text(PhoneMarkdown.inline(cell))
                                    .font(.caption)
                                    .foregroundStyle(N.body)
                            }
                        }
                    }
                }
                .padding(10)
            }
            .background(N.surfaceSubtle, in: RoundedRectangle(cornerRadius: 9, style: .continuous))
        case .rule:
            Rectangle().fill(N.hairline).frame(height: 1).padding(.vertical, 4)
        }
    }
}

private enum PhoneMarkdown {
    struct Item: Equatable {
        var text: String
        var depth: Int
        var task: Bool?
    }

    enum Block: Equatable {
        case heading(Int, String)
        case paragraph(String)
        case list([Item], ordered: Bool)
        case quote(String)
        case code(String, language: String)
        case table([String], [[String]])
        case rule
    }

    static func inline(_ s: String) -> AttributedString {
        var t = s.replacingOccurrences(of: #"!\[([^\]]*)\]\(([^)]*)\)"#, with: "[$1]($2)", options: .regularExpression)
        t = t.replacingOccurrences(of: #"<[^>]+>"#, with: "", options: .regularExpression)
        var a = (try? AttributedString(markdown: t, options: .init(interpretedSyntax: .inlineOnlyPreservingWhitespace))) ?? AttributedString(t)
        for run in a.runs {
            if let intent = run.inlinePresentationIntent, intent.contains(.code) {
                a[run.range].font = N.mono(11.5)
                a[run.range].backgroundColor = N.surfacePill
                a[run.range].foregroundColor = N.text
            }
            if run.link != nil {
                a[run.range].foregroundColor = N.sky
            }
        }
        return a
    }

    static func blocks(_ text: String) -> [Block] {
        var out: [Block] = []
        var para: [String] = []
        var lines = text.replacingOccurrences(of: "\r\n", with: "\n").components(separatedBy: "\n")[...]

        func flush() {
            if !para.isEmpty { out.append(.paragraph(para.joined(separator: " "))) }
            para = []
        }

        while let line = lines.popFirst() {
            let trimmed = line.trimmingCharacters(in: .whitespaces)

            if trimmed.hasPrefix("```") || trimmed.hasPrefix("~~~") {
                flush()
                let fence = String(trimmed.prefix(3))
                var body: [String] = []
                while let l = lines.popFirst(), !l.trimmingCharacters(in: .whitespaces).hasPrefix(fence) { body.append(l) }
                out.append(.code(body.joined(separator: "\n"), language: String(trimmed.dropFirst(3)).trimmingCharacters(in: .whitespaces)))
            } else if trimmed.isEmpty {
                flush()
            } else if let h = heading(trimmed) {
                flush()
                out.append(h)
            } else if ["---", "***", "___"].contains(where: { trimmed.replacingOccurrences(of: " ", with: "").hasPrefix($0) && Set(trimmed.replacingOccurrences(of: " ", with: "")).count == 1 }) {
                flush()
                out.append(.rule)
            } else if trimmed.hasPrefix(">") {
                flush()
                var quote = [String(trimmed.dropFirst()).trimmingCharacters(in: .whitespaces)]
                while let next = lines.first, next.trimmingCharacters(in: .whitespaces).hasPrefix(">") {
                    quote.append(String(next.trimmingCharacters(in: .whitespaces).dropFirst()).trimmingCharacters(in: .whitespaces))
                    lines.removeFirst()
                }
                out.append(.quote(quote.joined(separator: " ")))
            } else if let first = listItem(line) {
                flush()
                var items = [first.item]
                while let next = lines.first {
                    if let i = listItem(next) {
                        items.append(i.item)
                    } else if !next.trimmingCharacters(in: .whitespaces).isEmpty, next.hasPrefix("  "), !items.isEmpty {
                        items[items.count - 1].text += " " + next.trimmingCharacters(in: .whitespaces)
                    } else {
                        break
                    }
                    lines.removeFirst()
                }
                out.append(.list(items, ordered: first.ordered))
            } else if trimmed.hasPrefix("|"), let sep = lines.first, isTableSeparator(sep) {
                flush()
                lines.removeFirst()
                var rows: [[String]] = []
                while let next = lines.first, next.trimmingCharacters(in: .whitespaces).hasPrefix("|") {
                    rows.append(cells(next))
                    lines.removeFirst()
                }
                out.append(.table(cells(trimmed), rows))
            } else if let next = lines.first, isSetextUnderline(next) {
                flush()
                out.append(.heading(next.contains("=") ? 1 : 2, trimmed))
                lines.removeFirst()
            } else {
                para.append(trimmed)
            }
        }
        flush()
        return out
    }

    private static func heading(_ s: String) -> Block? {
        let hashes = s.prefix(while: { $0 == "#" }).count
        guard (1 ... 6).contains(hashes), s.dropFirst(hashes).first == " " else { return nil }
        let title = s.dropFirst(hashes).trimmingCharacters(in: .whitespaces).trimmingCharacters(in: CharacterSet(charactersIn: "#")).trimmingCharacters(in: .whitespaces)
        return .heading(hashes, title)
    }

    private static func isSetextUnderline(_ s: String) -> Bool {
        let t = s.trimmingCharacters(in: .whitespaces)
        return t.count >= 3 && (Set(t) == ["="] || Set(t) == ["-"])
    }

    private static func listItem(_ line: String) -> (item: Item, ordered: Bool)? {
        let indent = line.prefix(while: { $0 == " " }).count
        let s = line.dropFirst(indent)
        var ordered = false
        var rest: Substring
        if let m = s.first, "-*+".contains(m), s.dropFirst().first == " " {
            rest = s.dropFirst(2)
        } else {
            let digits = s.prefix(while: \.isNumber)
            guard !digits.isEmpty, digits.count <= 9 else { return nil }
            let after = s.dropFirst(digits.count)
            guard let p = after.first, p == "." || p == ")", after.dropFirst().first == " " else { return nil }
            rest = after.dropFirst(2)
            ordered = true
        }
        var task: Bool?
        if rest.hasPrefix("[ ] ") { task = false; rest = rest.dropFirst(4) }
        if rest.lowercased().hasPrefix("[x] ") { task = true; rest = rest.dropFirst(4) }
        return (Item(text: rest.trimmingCharacters(in: .whitespaces), depth: indent / 2, task: task), ordered)
    }

    private static func isTableSeparator(_ s: String) -> Bool {
        let t = s.trimmingCharacters(in: .whitespaces)
        return t.hasPrefix("|") && t.contains("-") && t.allSatisfy { "|-: ".contains($0) }
    }

    private static func cells(_ s: String) -> [String] {
        var t = s.trimmingCharacters(in: .whitespaces)
        if t.hasPrefix("|") { t.removeFirst() }
        if t.hasSuffix("|") { t.removeLast() }
        return t.split(separator: "|", omittingEmptySubsequences: false).map { $0.trimmingCharacters(in: .whitespaces) }
    }
}
