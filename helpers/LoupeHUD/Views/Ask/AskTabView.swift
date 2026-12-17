import SwiftUI

/// The Ask tab: what Ben asked the session box's session and what it
/// answered, oldest first, with a line to type a question where the box
/// takes a spoken one. The session itself is left out of the Projects tab
/// (`AskBox.isBoxSession`); "Open session" shows its tab in Loupe, which is
/// where a permission it waits on is answered. Its look is the plainest
/// that works, until Ben says how it should look.
struct AskTabView: View {
    @EnvironmentObject var ask: AskSession
    @Environment(\.fontScale) private var scale
    let openSession: () -> Void
    @State private var draft = ""

    private var words: String { draft.trimmingCharacters(in: .whitespacesAndNewlines) }

    var body: some View {
        VStack(spacing: 0) {
            if ask.log.entries.isEmpty {
                Text("Nothing asked yet. Hold right Option with right Command and speak, or type below.")
                    .font(.smallFont(scale))
                    .foregroundColor(.secondary)
                    .multilineTextAlignment(.center)
                    .padding(24)
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            } else {
                ScrollViewReader { proxy in
                    ScrollView {
                        LazyVStack(alignment: .leading, spacing: 16) {
                            ForEach(ask.log.entries) { entry in
                                AskEntryRow(entry: entry, openSession: openSession).id(entry.id)
                            }
                        }
                        .padding(14)
                    }
                    .onAppear { proxy.scrollTo(ask.log.entries.last?.id, anchor: .bottom) }
                    .onChange(of: ask.log.entries.last) {
                        proxy.scrollTo(ask.log.entries.last?.id, anchor: .bottom)
                    }
                }
            }

            Divider().opacity(0.5)

            HStack(alignment: .bottom, spacing: 8) {
                TextField("Ask the session", text: $draft, axis: .vertical)
                    .lineLimit(1...5)
                    .textFieldStyle(.plain)
                    .font(.bodyFont(scale))
                    .onSubmit(send)
                Button("Send", action: send)
                    .disabled(words.isEmpty)
                Button("Open session", action: openSession)
                    .buttonStyle(.borderless)
                    .hudTip("Show the session's tab in Loupe")
            }
            .font(.smallFont(scale))
            .padding(.horizontal, 14)
            .padding(.vertical, 10)
        }
    }

    private func send() {
        guard !words.isEmpty else { return }
        ask.send(words, typed: true)
        draft = ""
    }
}

/// One exchange: when and over what it was asked, the question, the answer.
private struct AskEntryRow: View {
    let entry: AskLog.Entry
    let openSession: () -> Void
    @Environment(\.fontScale) private var scale

    private var status: String? {
        switch entry.state {
        case .sending: return "Sending"
        case .working: return "Working"
        case .approval: return "Waiting on a permission"
        case .failed: return "Not answered"
        case .reply: return nil
        }
    }

    private var answer: String {
        entry.state == .failed ? entry.text.prefix(1).uppercased() + entry.text.dropFirst() : entry.text
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 5) {
            HStack(spacing: 8) {
                Text(entry.askedAt.formatted(date: .abbreviated, time: .shortened))
                if let status {
                    Text(status).foregroundColor(entry.state == .failed ? .red : .blue)
                }
            }
            .font(.captionFont(scale))
            .foregroundColor(.secondary)

            Text(entry.question)
                .font(.bodyMedium(scale))
                .fixedSize(horizontal: false, vertical: true)
                .textSelection(.enabled)

            if let inFront = entry.inFront {
                Text("In front: \(inFront)")
                    .font(.captionFont(scale))
                    .foregroundColor(.secondary)
                    .lineLimit(2)
                    .truncationMode(.middle)
            }

            if !answer.isEmpty {
                Text(answer)
                    .font(.bodyFont(scale))
                    .foregroundColor(entry.state == .reply ? .primary : .secondary)
                    .fixedSize(horizontal: false, vertical: true)
                    .textSelection(.enabled)
            }

            if entry.state == .approval {
                Button("Answer it in the session", action: openSession)
                    .buttonStyle(.link)
                    .font(.smallFont(scale))
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }
}
