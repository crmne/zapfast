import Foundation
import NaturalLanguage
#if compiler(>=6.2) && canImport(Translation)
import Translation

@available(macOS 26, *)
private func languages() async -> [[String: String]] {
    let availability: LanguageAvailability
    #if compiler(>=6.3)
    if #available(macOS 26.4, *) {
        availability = LanguageAvailability(preferredStrategy: .highFidelity)
    } else {
        availability = LanguageAvailability()
    }
    #else
    availability = LanguageAvailability()
    #endif
    return await availability.supportedLanguages.map { language in
        let id = language.minimalIdentifier
        let native = Locale(identifier: id).localizedString(forIdentifier: id) ?? ""
        return ["id": id, "name": Locale.current.localizedString(forIdentifier: id) ?? id, "native": native]
    }.sorted { ($0["name"] ?? "").localizedStandardCompare($1["name"] ?? "") == .orderedAscending }
}

// One session per detected source. An ambiguous message or a missing model must
// never prompt for a download in the middle of scrolling through a chat.
@available(macOS 26, *)
private func translate(_ texts: [String], to target: Locale.Language) async -> [[String: String]] {
    var output = Array(repeating: ["status": "failed"], count: texts.count)
    var groups: [String: [Int]] = [:]
    for (index, text) in texts.enumerated() {
        guard let source = NLLanguageRecognizer.dominantLanguage(for: text) else {
            output[index] = ["status": "unclear"]
            continue
        }
        if Locale.Language(identifier: source.rawValue).languageCode == target.languageCode {
            output[index] = ["status": "same"]
        } else {
            groups[source.rawValue, default: []].append(index)
        }
    }
    for (code, indices) in groups {
        let source = Locale.Language(identifier: code)
        let session: TranslationSession
        #if compiler(>=6.3)
        if #available(macOS 26.4, *) {
            session = TranslationSession(installedSource: source, target: target, preferredStrategy: .highFidelity)
        } else {
            session = TranslationSession(installedSource: source, target: target)
        }
        #else
        session = TranslationSession(installedSource: source, target: target)
        #endif
        guard await session.isReady else {
            for index in indices { output[index] = ["status": "missing"] }
            continue
        }
        let requests = indices.map { TranslationSession.Request(sourceText: texts[$0]) }
        if let responses = try? await session.translations(from: requests) {
            for (index, response) in zip(indices, responses) {
                output[index] = ["status": "translated", "text": response.targetText]
            }
        }
    }
    return output
}
#endif

// The Rust worker owns the input during this call. No Swift pointer crosses an
// await. Only the worker waits on the semaphore, never the main thread.
private final class Reply: @unchecked Sendable {
    let ready = DispatchSemaphore(value: 0)
    var json: String?
}

@_cdecl("zapfast_translate")
public func runTranslation(_ input: UnsafePointer<CChar>) -> UnsafeMutablePointer<CChar>? {
    #if compiler(>=6.2) && canImport(Translation)
    if #available(macOS 26, *),
       let request = try? JSONDecoder().decode([String].self, from: Data(String(cString: input).utf8)) {
        let reply = Reply()
        Task.detached {
            defer { reply.ready.signal() }
            let rows: [[String: String]]
            if let target = request.first {
                rows = await translate(Array(request.dropFirst()), to: Locale.Language(identifier: target))
            } else {
                rows = await languages()
            }
            if let data = try? JSONEncoder().encode(rows) {
                reply.json = String(decoding: data, as: UTF8.self)
            }
        }
        guard reply.ready.wait(timeout: .now() + 45) == .success, let json = reply.json else { return nil }
        return strdup(json)
    }
    #endif
    return nil
}

@_cdecl("zapfast_free_translation")
public func freeTranslation(_ value: UnsafeMutablePointer<CChar>) {
    free(value)
}
