import { memo } from "react";
import ReactMarkdown from "react-markdown";
import remarkMath from "remark-math";
import rehypeKatex from "rehype-katex";
import rehypeHighlight from "rehype-highlight";
import "katex/dist/katex.min.css";
import "highlight.js/styles/github-dark.css";

export default memo(function TechnicalMarkdown({ text }: { text: string }) {
  // Accept the alternate LaTeX delimiters while leaving code fences and spans literal.
  const normalized = text.replace(
    /(`{3,}[\s\S]*?(?:`{3,}|$)|~{3,}[\s\S]*?(?:~{3,}|$)|`+[^`\n]*(?:`+|(?=\n)|$))|\\([()[\]])/g,
    (_match, code: string | undefined, delimiter: string) => code ?? (delimiter === "[" || delimiter === "]" ? "\n$$\n" : "$"),
  );
  return <ReactMarkdown skipHtml remarkPlugins={[remarkMath]}
    rehypePlugins={[[rehypeKatex, { trust: false, maxExpand: 200 }], rehypeHighlight]}
    components={{
      a: ({ children }) => <span>{children}</span>,
      img: ({ alt }) => alt ? <span>{alt}</span> : null,
    }}
  >{normalized}</ReactMarkdown>;
});
