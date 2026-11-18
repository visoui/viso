# A class.
require 'json'

module Shapes
  class Circle < Base
    attr_reader :radius

    def initialize(radius)
      @radius = radius
    end

    def area
      Math::PI * radius ** 2 # area
    end
  end
end

puts "done #{Shapes::Circle.new(2).area}" if __FILE__ == $0
