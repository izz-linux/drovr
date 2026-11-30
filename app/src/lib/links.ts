const PR_PATH = /^\/[A-Za-z0-9_.-]+\/[A-Za-z0-9_.-]+\/pull\/\d+\/?$/;

/** Whether `text` is a GitHub pull request URL, the only kind of link a
 *  builder's result may open. */
export function isGithubPr(text: string): boolean {
  try {
    const u = new URL(text);
    return u.protocol === "https:" && u.hostname === "github.com" && !u.username && !u.password && !u.port && PR_PATH.test(u.pathname);
  } catch {
    return false;
  }
}
