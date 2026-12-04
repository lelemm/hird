/** A captured writer or adapter can be used until its owner ends this generation. */
export class Generation {
  private ended = false;

  get current(): boolean {
    return !this.ended;
  }

  check(operation: string): void {
    if (this.ended) throw new GenerationClosed(operation);
  }

  end(): void {
    this.ended = true;
  }
}

/** No call reached the captured writer or provider. */
export class GenerationClosed extends Error {
  constructor(operation: string) {
    super(`${operation}: generation has closed`);
  }
}
