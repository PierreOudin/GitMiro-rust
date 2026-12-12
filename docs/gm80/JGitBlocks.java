// GM-80: prints the conflict blocks the Kotlin app computes (GetConflictFileGitAction: JGit MergeAlgorithm with
// HistogramDiff over the base, current and incoming stages) for the fixtures of
// `prints_blocks_for_the_jgit_comparison` in src-tauri/src/conflict_blocks_tests.rs, in the same format.
// Run: java -cp org.eclipse.jgit-7.7.0.202606012155-r.jar;slf4j-api-2.0.17.jar JGitBlocks.java
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.List;
import org.eclipse.jgit.diff.DiffAlgorithm;
import org.eclipse.jgit.diff.RawText;
import org.eclipse.jgit.diff.RawTextComparator;
import org.eclipse.jgit.merge.MergeAlgorithm;
import org.eclipse.jgit.merge.MergeChunk;
import org.eclipse.jgit.merge.MergeResult;

public class JGitBlocks {
    static final String[][] FIXTURES = {
        {"two blocks", "1\n2\n3\n4\n5\n6\n7\n8\n9\n10\n", "1\n2 current\n3\n4\n5\n6\n7\n8 current\n9\n10\n", "1\n2 incoming\n3\n4\n5\n6\n7\n8 incoming\n9\n10\n"},
        {"touching changes", "1\n2\n3\n4\n5\n6\n7\n", "1\n2c\n3\n4\n5c\n6\n7\n", "1\n2\n3i\n4\n5\n6i\n7\n"},
        {"three blocks", "a\n-\nb\n-\nc\n", "a current\n-\nb current\n-\nc current\n", "a incoming\n-\nb incoming\n-\nc incoming\n"},
        {"lines to pick", "a\nx\nb\n", "a\nc1\nc2\nc3\nb\n", "a\ni1\ni2\nb\n"},
        {"no newline at end", "a\nb", "a\ncurrent", "a\nincoming"},
        {"one side without newline", "a\nb\n", "a\ncurrent", "a\nincoming\n"},
        {"crlf", "a\r\nb\r\nc\r\n", "a\r\ncurrent\r\nc\r\n", "a\r\nincoming\r\nc\r\n"},
        {"add/add, same ends", "", "same\ncurrent\nend\n", "same\nincoming\nend\n"},
        {"add/add, same middle", "", "x\nmid\ny\n", "z\nmid\nw\n"},
        {"same first line in block", "a\nx\nb\n", "a\nk\nc1\nb\n", "a\nk\ni1\nb\n"},
        {"same change and a conflict", "1\n2\n3\n4\n5\n", "1\nB\n3\n4\nc\n", "1\nB\n3\n4\ni\n"},
    };

    /** RawText giving the exact bytes of each line, line ending included (as Kotlin's LinesRawText). */
    static class Lines extends RawText {
        Lines(byte[] content) { super(content); }
        List<String> get(int begin, int end) {
            List<String> result = new ArrayList<>();
            for (int line = begin; line < end; line++) {
                result.add(new String(content, lines.get(line + 1), lines.get(line + 2) - lines.get(line + 1), StandardCharsets.UTF_8));
            }
            return result;
        }
    }

    static String show(List<String> lines) {
        List<String> shown = new ArrayList<>();
        for (String line : lines) shown.add("\"" + line.replace("\r", "\\r").replace("\n", "\\n") + "\"");
        return "[" + String.join(", ", shown) + "]";
    }

    public static void main(String[] args) {
        for (String[] fixture : FIXTURES) {
            Lines[] sequences = new Lines[3];
            for (int i = 0; i < 3; i++) sequences[i] = new Lines(fixture[i + 1].getBytes(StandardCharsets.UTF_8));
            MergeResult<RawText> result = new MergeAlgorithm(DiffAlgorithm.getAlgorithm(DiffAlgorithm.SupportedAlgorithm.HISTOGRAM))
                .merge(RawTextComparator.DEFAULT, sequences[0], sequences[1], sequences[2]);
            System.out.println("# " + fixture[0]);
            List<String> current = null, incoming = null;
            for (MergeChunk chunk : result) {
                List<String> lines = sequences[chunk.getSequenceIndex()].get(chunk.getBegin(), chunk.getEnd());
                switch (chunk.getConflictState()) {
                    case NO_CONFLICT -> {
                        if (current != null || incoming != null) System.out.println("X " + show(current == null ? List.of() : current) + " | " + show(incoming == null ? List.of() : incoming));
                        current = null; incoming = null;
                        System.out.println("C " + show(lines));
                    }
                    case FIRST_CONFLICTING_RANGE -> {
                        if (current != null || incoming != null) System.out.println("X " + show(current == null ? List.of() : current) + " | " + show(incoming == null ? List.of() : incoming));
                        current = lines; incoming = null;
                    }
                    case NEXT_CONFLICTING_RANGE -> incoming = lines;
                    default -> {}
                }
            }
            if (current != null || incoming != null) System.out.println("X " + show(current == null ? List.of() : current) + " | " + show(incoming == null ? List.of() : incoming));
        }
    }
}
